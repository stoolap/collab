// @vitest-environment jsdom
import { expect, test } from "vitest";
import { mountSvg, parseSvg } from "../tsp/content/svg";

const svg = (body: string, attrs = 'viewBox="0 0 20 10"') => `<svg xmlns="http://www.w3.org/2000/svg" ${attrs}>${body}</svg>`;

test("SVG sizes come from dimensions or viewBox; XML declarations do not override them", () => {
  expect(parseSvg(svg(""))).toMatchObject({ width: 20, height: 10, styled: false });
  expect(parseSvg(svg("", 'width="30" viewBox="0 0 20 10"'))).toMatchObject({ width: 30, height: 15 });
  expect(parseSvg(svg("", 'width="12" height="8"'))).toMatchObject({ width: 12, height: 8 });
  expect(parseSvg(svg("", 'viewBox="0 0 0 10"'))).toBeUndefined();
  expect(parseSvg(svg("", 'width="50%" height="8"'))).toBeUndefined();
  expect(parseSvg('<!DOCTYPE svg SYSTEM "https://example.invalid/dtd">' + svg(""))).toBeUndefined();
  expect(parseSvg(svg("<g>"))).toBeUndefined();
  expect(parseSvg(svg("<style>circle{fill:red}</style>"))?.styled).toBe(true);
  expect(parseSvg(svg('<g style="fill:red"/>'))?.styled).toBe(true);
});

test("SVG copies allowlisted elements and local references without importing foreign nodes", () => {
  const parsed = parseSvg(svg(`<defs><linearGradient id="paint"><stop stop-color="#fff"/></linearGradient></defs>
    <rect id="a" class="tile" fill="url(#paint)" stroke="url(https://example.invalid/a)" onclick="noop()"/>
    <use href="#a"/><use href="https://example.invalid/a"/><path clip-path="u&#92;72 l(/a)"/>
    <script>noop()</script><image href="/a"/><foreignObject><div xmlns="http://www.w3.org/1999/xhtml">bad</div></foreignObject>`))!;
  const first = mountSvg(parsed.svg, document, "first-")!;
  const second = mountSvg(parsed.svg, document, "second-")!;
  expect(first.querySelector(".tile")?.getAttribute("fill")).toBe("url(#first-paint)");
  expect(second.querySelector(".tile")?.getAttribute("fill")).toBe("url(#second-paint)");
  expect(first.querySelector(".tile")?.getAttribute("id")).toBe("first-a");
  expect([...first.querySelectorAll("use")].map(use => use.getAttribute("href"))).toEqual(["#first-a", null]);
  expect(first.querySelector("script, image, foreignObject, [onclick], [stroke], [clip-path]")).toBeNull();
});
