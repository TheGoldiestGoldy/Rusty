// SPDX-License-Identifier: GPL-3.0-or-later
use super::NodeSpans;
use crate::StereoFrame;

fn push(spans: &mut NodeSpans, range: std::ops::Range<usize>) {
    for at in range {
        let value = at as f32;
        let pre_fx = StereoFrame {
            left: value,
            right: -value,
        };
        let post_fx = StereoFrame {
            left: value + 100.0,
            right: -value - 100.0,
        };
        spans.push(at, pre_fx, post_fx);
    }
}

#[test]
fn mix_mf02_node_spans_carry_offsets_across_split_graph_calls() {
    let frame = |value: f32| crate::StereoFrame {
        left: value,
        right: value,
    };
    let mut spans = super::NodeSpans::new(4);
    spans.begin();
    spans.push(0, frame(1.0), frame(5.0));
    spans.push(1, frame(2.0), frame(6.0));
    // The next graph call in the same export call counts from zero again.
    spans.rebase();
    spans.push(0, frame(3.0), frame(7.0));
    spans.push(1, frame(4.0), frame(8.0));
    let (pre, post) = spans.taken(4).expect("whole call");
    assert_eq!(
        pre.iter().map(|f| f.left).collect::<Vec<_>>(),
        [1.0, 2.0, 3.0, 4.0]
    );
    assert_eq!(
        post.iter().map(|f| f.left).collect::<Vec<_>>(),
        [5.0, 6.0, 7.0, 8.0]
    );
    // Without a rebase, a restarted offset spoils the call.
    spans.begin();
    spans.push(0, frame(1.0), frame(1.0));
    spans.push(0, frame(2.0), frame(2.0));
    assert!(spans.taken(2).is_none());
}

#[test]
fn mix_mf02_node_spans_keep_every_span_in_order() {
    let mut spans = NodeSpans::new(8);
    push(&mut spans, 0..3);
    push(&mut spans, 3..8);
    let (pre_fx, post_fx) = spans.taken(8).expect("whole call");
    for at in 0..8 {
        assert_eq!(pre_fx[at].left, at as f32);
        assert_eq!(post_fx[at].right, -(at as f32) - 100.0);
    }
}

#[test]
fn mix_mf02_node_spans_refuse_a_missing_or_replaced_span() {
    let mut spans = NodeSpans::new(8);
    // A span restarts at offset 0, though the final count still matches.
    push(&mut spans, 0..3);
    push(&mut spans, 0..3);
    push(&mut spans, 3..8);
    assert!(spans.taken(8).is_none());
    // A skipped span.
    spans.begin();
    push(&mut spans, 0..3);
    push(&mut spans, 5..8);
    assert!(spans.taken(8).is_none());
    // A short count, then an overflow.
    spans.begin();
    push(&mut spans, 0..7);
    assert!(spans.taken(8).is_none());
    push(&mut spans, 7..9);
    assert!(spans.taken(8).is_none());
    spans.begin();
    push(&mut spans, 0..8);
    assert!(spans.taken(8).is_some());
}
