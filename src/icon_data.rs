#[cfg(not(target_arch = "wasm32"))]
const ICON_PNG: &[u8] = include_bytes!("../assets/icons/512x512/hexu.png");

/// Decodes the embedded hexu PNG icon for native window chrome (X11, macOS, and Windows).
#[cfg(not(target_arch = "wasm32"))]
pub fn app_icon() -> egui::IconData {
    match eframe::icon_data::from_png_bytes(ICON_PNG) {
        Ok(icon) => icon,
        Err(err) => {
            log::warn!("failed to decode embedded app icon: {err}");
            egui::IconData::default()
        }
    }
}

#[cfg(target_arch = "wasm32")]
pub fn app_icon() -> egui::IconData {
    egui::IconData::default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_icon_decodes_as_rgba_squircle() {
        let icon = app_icon();
        assert_eq!((icon.width, icon.height), (512, 512));
        assert_eq!(icon.rgba.len(), 512 * 512 * 4);
        // Transparent corner outside the squircle, opaque dark tile inside.
        assert_eq!(icon.rgba[3], 0);
        let top_tile = (40 * 512 + 256) * 4;
        assert_eq!(icon.rgba[top_tile + 3], 255);
        assert!(icon.rgba[top_tile] < 40 && icon.rgba[top_tile + 1] < 40 && icon.rgba[top_tile + 2] < 45);
        // Opaque amber cursor accent (`#f59e0b`) and white hexagon pixels both decode cleanly.
        let has_amber = icon
            .rgba
            .chunks_exact(4)
            .any(|px| px[3] == 255 && px[0] > 220 && px[1] > 140 && px[2] < 40);
        let has_white = icon
            .rgba
            .chunks_exact(4)
            .any(|px| px[3] == 255 && px[0] > 240 && px[1] > 240 && px[2] > 240);
        assert!(has_amber, "app icon missing amber cursor accent");
        assert!(has_white, "app icon missing white hexagon");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn all_shipped_app_icon_sizes_decode_with_exact_dimensions() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/icons");
        for size in [16u32, 32, 48, 64, 128, 256, 512, 1024] {
            let path = dir.join(format!("{size}x{size}/hexu.png"));
            let bytes = std::fs::read(&path)
                .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
            let icon = eframe::icon_data::from_png_bytes(&bytes)
                .unwrap_or_else(|e| panic!("failed to decode {}: {e}", path.display()));
            assert_eq!((icon.width, icon.height), (size, size), "{}", path.display());
            assert_eq!(icon.rgba.len(), (size * size * 4) as usize);
            assert_eq!(icon.rgba[3], 0, "{} corner should be transparent", path.display());
            let has_dark = icon
                .rgba
                .chunks_exact(4)
                .any(|px| px[3] == 255 && px[0] < 40 && px[1] < 40 && px[2] < 45);
            let has_white = icon
                .rgba
                .chunks_exact(4)
                .any(|px| px[3] > 200 && px[0] > 230 && px[1] > 230 && px[2] > 230);
            let has_amber = icon
                .rgba
                .chunks_exact(4)
                .any(|px| px[3] > 200 && px[0] > 200 && px[1] > 120 && px[2] < 60);
            assert!(has_dark, "{} missing dark tile", path.display());
            assert!(has_white, "{} missing white hexagon", path.display());
            assert!(has_amber, "{} missing amber cursor accent", path.display());
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn logo_parts_sheet_decodes_with_expected_tile_grid() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/icons/logo-parts.png");
        let bytes = std::fs::read(&path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
        let sheet = eframe::icon_data::from_png_bytes(&bytes)
            .unwrap_or_else(|e| panic!("failed to decode {}: {e}", path.display()));
        assert_eq!((sheet.width, sheet.height), (768, 288));
        assert_eq!(sheet.rgba.len(), 768 * 288 * 4);
        // Each of the 3 tiles in both the 256 px and 32 px rows has opaque pixels,
        // with strictly white hexagon/letter tiles (for clean tinting) and amber cursor tile.
        for (row_y, tile) in [(0usize, 256usize), (256usize, 32usize)] {
            for col in 0..3usize {
                let x0 = col * tile;
                let mut opaque_count = 0usize;
                for y in row_y..row_y + tile {
                    for x in x0..x0 + tile {
                        let px = &sheet.rgba[(y * 768 + x) * 4..][..4];
                        if px[3] == 255 {
                            opaque_count += 1;
                            if col < 2 {
                                assert_eq!(
                                    &px[..3],
                                    &[255, 255, 255],
                                    "logo-parts tile col={col} size={tile} must stay white for tinting"
                                );
                            } else {
                                assert!(
                                    px[0] > 220 && px[1] > 140 && px[2] < 40,
                                    "logo-parts cursor tile size={tile} expected amber, got {px:?}"
                                );
                            }
                        }
                    }
                }
                assert!(opaque_count > 0, "logo-parts tile col={col} size={tile} is empty");
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn hexu_source_svg_parses_and_renders() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/icons/hexu.svg");
        let bytes = std::fs::read(&path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
        let hint = egui::SizeHint::Size {
            width: 64,
            height: 64,
            maintain_aspect_ratio: true,
        };
        let img = egui_extras::image::load_svg_bytes_with_size(&bytes, hint, &Default::default())
            .unwrap_or_else(|e| panic!("failed to rasterize {}: {e}", path.display()));
        assert_eq!(img.resolution(), [64, 64]);
        assert!(img.pixels().iter().any(|px| px.a() == 255));
    }
}
