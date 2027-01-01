import { $ } from "bun";
import { existsSync } from "node:fs";

process.chdir(import.meta.dir);
const logo = await Bun.file("hexu.svg").text();

function render(size: number, css = "") {
  const source = Buffer.from(logo.replace("</svg>", `<style>${css}</style></svg>`));
  return $`rsvg-convert -w ${size} < ${source}`.arrayBuffer();
}

const compact = "#logo {display:none} #compact {display:inline}";
for (const size of [16, 32, 48, 64, 128, 256, 512, 1024]) {
  const png = await render(size, size <= 32 ? compact : "");
  await Bun.write(`${size}x${size}/hexu.png`, png);
}
await Bun.write("../../../../docs/images/logo.png", Bun.file("1024x1024/hexu.png"));

// The mobile apps are separate repositories beside this one.
const ios = "../../../ios/Assets.xcassets/AppIcon.appiconset";
if (existsSync(ios)) await Bun.write(`${ios}/hexu.png`, await render(1024, "#bleed {display:inline}"));

const android = "../../../android/src/main/res/drawable-xxxhdpi";
if (existsSync(android)) {
  // A launcher can cut all but the middle 264 px, which the corners of the hexagon stay in.
  const foreground = await render(360, "#tile {display:none}");
  await $`magick - -gravity center -background none -extent 432x432 -strip PNG32:${android}/hexu_foreground.png < ${foreground}`;
}

// The app turns the hexagon, and colors it and the letter for its theme: each part has a white tile of its
// own. The second row is for small sizes.
const tile = (id: string, column: number, y: number, side: number, units: number) => {
  const shape = logo.match(new RegExp(`<path id="${id}"[^>]*/>`))![0].replace("#141518", "#fff");
  const from = 512 - units / 2;
  return `<svg x="${column * side}" y="${y}" width="${side}" height="${side}" viewBox="${from} ${from} ${units} ${units}">${shape}</svg>`;
};
const parts = ["hexagon", "h", "cursor"].map((id, i) => tile(id, i, 0, 256, 600) + tile(`small-${id}`, i, 256, 32, 704));
const sheet = Buffer.from(`<svg xmlns="http://www.w3.org/2000/svg" width="768" height="288">${parts.join("")}</svg>`);
await $`rsvg-convert < ${sheet} | magick - -strip PNG32:logo-parts.png`;
