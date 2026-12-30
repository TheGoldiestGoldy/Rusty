// SPDX-License-Identifier: GPL-3.0-or-later
use super::*;

const LIMIT: usize = 1 << 34;

/// The same numbers on every run.
struct Numbers(u64);

impl Numbers {
    fn next(&mut self, below: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % below as u64) as usize
    }
}

fn layout(size: usize, align: usize) -> Layout {
    Layout::from_size_align(size, align).unwrap()
}

#[test]
fn every_size_gets_the_smallest_class_that_holds_it() {
    for size in 1..=LARGEST_CLASS {
        let class = class_at_least(size);
        assert!(class_size(class) >= size, "{size} does not fit");
        assert!(
            class == 0 || class_size(class - 1) < size,
            "{size} fits a smaller class"
        );
    }
    assert_eq!(class_size(CLASSES - 1), LARGEST_CLASS);
}

#[test]
fn blocks_are_aligned_and_never_overlap() {
    let mut heap = Heap::new();
    let mut numbers = Numbers(0x9e37_79b9_7f4a_7c15);
    let mut held: BTreeMap<usize, Layout> = BTreeMap::new();
    for _ in 0..60_000 {
        if held.len() > 400 || (!held.is_empty() && numbers.next(5) < 2) {
            let index = numbers.next(held.len());
            let offset = *held.keys().nth(index).unwrap();
            heap.free(offset, held.remove(&offset).unwrap());
            continue;
        }
        let align = 1 << numbers.next(17);
        let size = match numbers.next(4) {
            0 => numbers.next(64),
            1 => numbers.next(4_096),
            2 => numbers.next(64 * 1024),
            _ => numbers.next(4 * 1024 * 1024),
        };
        let layout = layout(size, align);
        let offset = heap.allocate(layout, LIMIT).unwrap();
        assert_eq!(offset % align, 0, "{layout:?} at {offset}");
        assert!(
            offset >= Returns::BYTES,
            "the first pages are not for blocks"
        );
        let end = offset + size.max(1);
        if let Some((&before, other)) = held.range(..=offset).next_back() {
            assert!(
                before + other.size().max(1) <= offset,
                "overlaps the one before"
            );
        }
        if let Some((&after, _)) = held.range(offset..).next() {
            assert!(end <= after, "overlaps the one after");
        }
        held.insert(offset, layout);
    }
    for (offset, layout) in held {
        heap.free(offset, layout);
    }
    assert_eq!(heap.live, 0);
}

#[test]
fn over_aligned_blocks_use_the_mapping_address_even_on_reuse() {
    let mut heap = Heap::new();
    heap.base = PAGE;
    let block = layout(128, 16 * PAGE);
    let offset = heap.allocate(block, LIMIT).unwrap();
    assert_eq!((heap.base + offset) % block.align(), 0);
    heap.free(offset, block);
    let again = heap.allocate(block, heap.top).unwrap();
    assert_eq!((heap.base + again) % block.align(), 0);
}

#[test]
fn freed_pages_join_and_are_used_again() {
    let mut heap = Heap::new();
    let megabyte = layout(1 << 20, 4096);
    let blocks: Vec<_> = (0..16)
        .map(|_| heap.allocate(megabyte, LIMIT).unwrap())
        .collect();
    let top = heap.top;
    // Out of order, so that ranges join on both sides.
    for index in (0..16).step_by(2).chain((1..16).step_by(2)) {
        heap.free(blocks[index], megabyte);
    }
    assert_eq!(heap.spans.len(), 1);
    assert_eq!(heap.by_length.len(), 1);
    heap.allocate(layout(16 << 20, 4096), LIMIT).unwrap();
    assert_eq!(
        heap.top, top,
        "one large block fits where the small ones were"
    );
}

#[test]
fn only_exact_live_returns_can_recycle_a_block() {
    let mut heap = Heap::new();
    let original = layout(63, 8);
    let actual = layout(64, 8);
    let block = heap.allocate(original, LIMIT).unwrap();
    let original_id = heap.last_id;
    heap.resize(block, actual);
    let id = heap.last_id;
    heap.release(block, actual, Some(id));
    assert_eq!(heap.live, 64, "not handed over yet");
    heap.take_unmapped(false);
    heap.release(0, actual, Some(id));
    heap.release(block + 8, actual, Some(id));
    heap.release(block, layout(64, 16), Some(id));
    heap.release(block, original, Some(id));
    heap.release(block, actual, Some(original_id));
    assert_eq!(heap.live, 64);
    heap.release(block, actual, Some(id));
    heap.release(block, actual, Some(id));
    assert_eq!(heap.live, 0);
    assert_eq!(heap.allocate(actual, LIMIT), Some(block));
    let new_id = heap.last_id;
    heap.release(block, actual, Some(id));
    let other = heap.allocate(actual, LIMIT).unwrap();
    assert_ne!(other, block);
    // An unrelated handover must not make a stale return valid again.
    heap.take_unmapped(false);
    heap.release(block, actual, Some(id));
    heap.release(other, actual, Some(new_id));
    assert_eq!(heap.live, 128);
    heap.release(block, actual, Some(new_id));
    assert_eq!(heap.live, 64);
    assert_eq!(heap.allocate(actual, LIMIT), Some(block));
}

#[test]
fn a_damaged_return_queue_is_left_alone() {
    // SAFETY: zero is a valid empty queue, and `Box` frees it with this layout.
    let queue = unsafe {
        let place = std::alloc::alloc_zeroed(Layout::new::<Returns>());
        assert!(!place.is_null());
        Box::from_raw(place.cast::<Returns>())
    };
    queue.give(4096, layout(64, 8), 42);
    queue.given.store(usize::MAX / 2, Ordering::Relaxed);
    queue.take(|_, _, _| panic!("freed what a damaged queue says"));
    queue.busy.store(true, Ordering::Relaxed);
    queue.discard();
    queue.take(|_, _, _| panic!("freed what a lost engine left"));
    assert!(!queue.busy.load(Ordering::Relaxed));
}

#[test]
fn a_full_region_refuses() {
    let mut heap = Heap::new();
    // The allocation identifier after the aligned payload needs one page.
    let limit = Returns::BYTES + (1 << 20) + PAGE;
    assert!(heap.allocate(layout(2 << 20, 4096), limit).is_none());
    assert!(heap.allocate(layout(1 << 20, 4096), limit).is_some());
    assert!(heap.allocate(layout(16, 16), limit).is_none());
}

#[test]
fn new_pages_are_reported_once_unless_freed_before() {
    let mut heap = Heap::new();
    let pages = layout(200_000, 8);
    let (first, second) = (
        heap.allocate(pages, LIMIT).unwrap(),
        heap.allocate(pages, LIMIT).unwrap(),
    );
    heap.free(first, pages);
    let length = 200_000_usize.next_multiple_of(4096);
    assert_eq!(heap.take_unmapped(false), [(second, length)]);
    assert_eq!(heap.take_unmapped(false), []);
    assert_eq!(
        heap.take_unmapped(true),
        [(second, length)],
        "a new process"
    );
}

#[test]
fn page_preparation_stays_in_range_and_includes_a_partial_last_page() {
    assert_eq!(
        page_samples(PAGE - 1, 2).collect::<Vec<_>>(),
        [PAGE - 1, PAGE]
    );
    assert_eq!(page_samples(7, PAGE - 7).collect::<Vec<_>>(), [7]);
    assert_eq!(page_samples(7, 0).next(), None);
}

#[test]
fn the_region_holds_what_is_written_and_gives_pages_back() {
    reserve().unwrap();
    let block = layout(3 << 20, 64);
    let start = std::ptr::NonNull::new(allocate(block)).expect("allocate the shared block");
    let address = start.addr().get();
    assert!(contains(address) && contains(address + block.size() - 1));
    // SAFETY: the block is live and writable for its entire size. Its
    // underlying region stays mapped even after the pages are returned.
    unsafe {
        map_pages(address, block.size());
        assert_eq!(resident(address, block.size()), block.size() / PAGE);
        start.write_bytes(7, block.size());
        assert_eq!(start.add(block.size() - 1).read(), 7);
    }
    // SAFETY: this is the live block from `allocate` above and its layout.
    unsafe { free(address, block) };
    assert_eq!(resident(address, block.size()), 0, "memory is given back");
    assert!(!contains(0) && !contains(&raw const start as usize));
}

/// Pages of a range that are in memory.
fn resident(start: usize, length: usize) -> usize {
    let mut pages = vec![0_u8; length.div_ceil(PAGE)];
    // SAFETY: the range is mapped, and `pages` has one entry for each page.
    let read = unsafe {
        libc::mincore(
            start as *mut libc::c_void,
            length,
            pages.as_mut_ptr().cast(),
        )
    };
    assert_eq!(read, 0);
    pages.iter().filter(|&&page| page & 1 == 1).count()
}
