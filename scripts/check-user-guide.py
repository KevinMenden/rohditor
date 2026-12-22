#!/usr/bin/env python3
"""Check the built user guide for what `mdbook build` accepts silently.

Run `mdbook build docs/user-guide` first. Fails on links to pages or headings that do not exist,
missing images, and pages that are not in SUMMARY.md. Links to other sites are not checked.
"""

import re
import sys
from html.parser import HTMLParser
from pathlib import Path
from urllib.parse import unquote, urlsplit

GUIDE = Path(__file__).resolve().parent.parent / "docs/user-guide"
SOURCE = GUIDE / "src"
BOOK = GUIDE / "book"
# Made by mdBook, with links relative to somewhere else.
GENERATED = {"404.html", "print.html", "toc.html"}


class Page(HTMLParser):
    """The link targets and the ids of one built page."""

    def __init__(self, path):
        super().__init__()
        self.targets = []
        self.ids = set()
        self.feed(path.read_text(encoding="utf-8"))

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        if "id" in attrs:
            self.ids.add(attrs["id"])
        target = attrs.get({"a": "href", "img": "src"}.get(tag))
        if target:
            self.targets.append(target)


def broken_links(pages):
    for path, page in pages.items():
        for target in dict.fromkeys(page.targets):
            url = urlsplit(target)
            if url.scheme or url.netloc:
                continue
            file = (path.parent / unquote(url.path)).resolve() if url.path else path
            if file.is_dir():
                file /= "index.html"
            if not file.is_file():
                yield f"{path.relative_to(BOOK)}: {target} does not exist"
            elif url.fragment and file in pages and unquote(url.fragment) not in pages[file].ids:
                yield f"{path.relative_to(BOOK)}: {target} has no such heading"


def unlisted_pages():
    summary = (SOURCE / "SUMMARY.md").read_text(encoding="utf-8")
    listed = {(SOURCE / link).resolve() for link in re.findall(r"\]\(([^)]+)\)", summary)}
    for page in sorted(SOURCE.rglob("*.md")):
        if page.name not in ("SUMMARY.md", "_template.md") and page.resolve() not in listed:
            yield f"{page.relative_to(SOURCE)} is not in SUMMARY.md"


def main():
    built = [path for path in sorted(BOOK.rglob("*.html")) if path.name not in GENERATED]
    if not built:
        sys.exit("no built book: run `mdbook build docs/user-guide` first")
    pages = {path: Page(path) for path in built}
    problems = [*unlisted_pages(), *broken_links(pages)]
    for problem in problems:
        print(problem, file=sys.stderr)
    if problems:
        sys.exit(1)
    print(f"the user guide is fine ({len(pages)} pages)")


if __name__ == "__main__":
    main()
