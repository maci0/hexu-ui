# Icons

## App icon

Edit `hexu.svg`; run `bun assets/icons/export.ts` from `hexu-ui/` root (`rsvg-convert`, ImageMagick 7).
- **Desktop:** 48/64/128/256/512/1024 px PNGs under `<size>x<size>/hexu.png`
- **Compact:** 16/32 px, larger shapes with every edge on a pixel (`#compact`)
- **iOS/Android:** 1024 px RGB `AppIcon.appiconset/hexu.png`; 432 px RGBA `drawable-xxxhdpi/hexu_foreground.png`
- **In the app:** `logo-parts.png`, painted by `ui::home::paint_logo`. Tiles of 256 px and, for small sizes, 32 px: hexagon and letter in white, which the theme tints, and the amber cursor

## Interface icons

- `lucide/`: `lucide-react-native` 1.50.0, ISC (`lucide/LICENSE`), white SVG, stroke 1.5 (`check.svg`: 2)
- `brands/`: `simple-icons` 16.40.0, CC0-1.0 (`brands/LICENSE.md`), white fill, no title
- `brands/{antigravity,grok,openai,zai}.svg`: `@lobehub/icons-static-svg` 1.107.0, MIT (`brands/LICENSE-lobe-icons`), white fill, no title
- `brands/microagent.svg`: project SVG/licence, white fill
- `brands/muse.svg`: Paseo `plugins/muse-provider/icon.svg`, Apache-2.0, white fill
- `brands-color/`: same paths/licences as `brands/`, brand colours adjusted per surface tone
- `files/`: `material-icon-theme` 5.32.0, MIT (`files/LICENSE`), 65% OKLab chroma
- `win2k/`: [`win2kcss`](https://github.com/maci0/win2kcss) `b311712` (`properties.svg` `cbaf447`), MIT (`win2k/LICENSE`), unchanged

Embedded by `src/icons.rs`. White icons tint per theme; `FileIcon` and `BrandIcon` adjust contrast across light, dark, glass, E-ink, and High Contrast surfaces via `SurfaceTone`. Use `widgets::paint_icon` at even sizes (whole-pixel alignment); Win2k swaps 16/32 px `win2k/` drawings via `win2k::drawing`.
