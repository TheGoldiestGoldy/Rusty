# SPDX-License-Identifier: GPL-3.0-or-later
"""Print the same chapters and images as the web manual, including offline links."""
import os
from pathlib import Path
from urllib.parse import urlsplit

from playwright.sync_api import sync_playwright


SITE = Path(__file__).resolve().parents[1] / "site"
WEB = "https://thegoldiestgoldy.github.io/Rusty/"


def local_file(route):
    # Keep public URLs in the PDF, but never read the live site during a build.
    url = route.request.url
    if url.startswith(WEB):
        path = (SITE / urlsplit(url[len(WEB):]).path).resolve()
        if path.is_relative_to(SITE) and path.is_file():
            route.fulfill(path=path)
            return
    route.abort()


def render(output):
    with sync_playwright() as pw:
        browser = pw.chromium.launch(executable_path=os.environ.get("CHROME_BIN"))
        page = browser.new_page(viewport={"width": 1440, "height": 1024})
        page.route("**/*", local_file)
        page.goto(WEB + "manual/index.html")
        page.emulate_media(media="print", reduced_motion="reduce")
        page.add_style_tag(path=SITE / "manual" / "print.css")
        page.evaluate("""async () => {
          // Keep the chapter numbers and anchors from the web edition.
          for (const id of ['timeline', 'steps']) {
            const heading = document.getElementById(id);
            const first = heading.closest('.chap');
            const rest = document.createElement('section');
            rest.className = 'chap';
            rest.id = id;
            const header = first.querySelector('.chap-head').cloneNode(true);
            header.querySelector('h2').textContent = heading.textContent;
            rest.append(header);
            while (heading.nextSibling) rest.append(heading.nextSibling);
            heading.remove();
            first.after(rest);
          }
          const chapters = [...document.querySelectorAll('.chap')];
          const contents = document.querySelector('.rail ol');
          const hero = document.querySelector('.hero');
          hero.querySelector('h1').textContent = 'Rusty';
          hero.querySelector('.sub').textContent = 'The Linux studio manual';
          hero.append(contents);
          // The lab needs a browser. Keep its public link in the offline edition.
          document.getElementById('knob-lab').remove();
          const effects = document.querySelector('#sound .faces');
          const picture = document.createElement('figure');
          picture.innerHTML = '<img src="img/bitcrush-chorus.jpg" alt="BITCRUSH and CHORUS">' +
            '<figcaption>BITCRUSH and CHORUS on a copy of Reese. Match each knob to its colour above.</figcaption>';
          effects.replaceWith(picture);
          document.querySelector('#sound noscript').remove();
          document.body.replaceChildren(hero, ...chapters);
          document.title = 'Rusty · The Linux studio manual';
          for (const image of document.images) image.loading = 'eager';
          await Promise.all([...document.images].map(img => img.decode()));
          await document.fonts.ready;
          for (const [i, chapter] of chapters.entries()) {
            const footer = document.createElement('footer');
            footer.textContent = 'RUSTY   /   LINUX DEVELOPMENT PREVIEW';
            const index = document.createElement('a');
            index.href = '#contents';
            index.textContent = 'CONTENTS     /     ' + String(i+2).padStart(2, '0');
            footer.append(index);
            chapter.append(footer);
          }
          hero.id = 'contents';
        }""")
        pages = page.locator(".hero, .chap")
        if pages.count() != 17:
            raise RuntimeError(f"Expected 17 pages including the cover, found {pages.count()} pages")
        for leaf in pages.all():
            # Only tighten longer chapters. A layout change must never silently clip.
            size = leaf.evaluate("""el => {
              const fits = () => {
                const end = el.querySelector('footer')?.getBoundingClientRect().top
                  ?? el.getBoundingClientRect().bottom;
                return [...el.children].filter(c => c.tagName !== 'FOOTER')
                  .every(child => child.getBoundingClientRect().bottom <= end - 14)
                  && el.scrollWidth <= el.clientWidth;
              };
              for (let pt=12; pt>=9; pt-=.25) {
                el.style.fontSize = pt + 'pt';
                if (fits()) return pt;
              }
              return 0;
            }""")
            name = leaf.get_attribute("id")
            if not size:
                raise RuntimeError(f"Check print layout of {name} before publishing")
            print(f"{name} · {size} pt")
        page.pdf(path=output, prefer_css_page_size=True, print_background=True,
                 tagged=True, outline=True)
        browser.close()


if __name__ == "__main__":
    render(SITE / "manual" / "rusty-manual.pdf")
