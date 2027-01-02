//! WebAssembly (`wasm32-unknown-unknown`) browser runtime for full desktop hexu-ui.
//!
//! Renders the real desktop `AppState` and `ui::render_app` onto an HTML `<canvas>` using
//! `eframe::WebRunner`, preferring a fast opaque WebGL2 context by default with
//! `?renderer=webgpu|webgl2` overrides, `?demo` simulated backend, and `?theme=...` selection.

#[cfg(target_arch = "wasm32")]
pub mod app;
pub mod demo;
pub mod transport;
pub mod url_util;

/// Active browser graphics backend reported in the UI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GraphicsBackend {
    WebGpu {
        adapter: Option<String>,
    },
    WebGl2 {
        renderer: Option<String>,
        fallback_reason: Option<String>,
    },
}

impl GraphicsBackend {
    pub const fn short_label(&self) -> &'static str {
        match self {
            Self::WebGpu { .. } => "WebGPU",
            Self::WebGl2 { .. } => "WebGL2",
        }
    }

    pub fn detail_text(&self) -> String {
        match self {
            Self::WebGpu { adapter } => match adapter.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(name) => format!("{name}, WebGPU"),
                None => "WebGPU".to_owned(),
            },
            Self::WebGl2 {
                renderer,
                fallback_reason,
            } => {
                let mut text = match renderer.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    Some(name) => format!("{name}, WebGL2"),
                    None => "WebGL2".to_owned(),
                };
                if let Some(reason) = fallback_reason.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    text.push_str(" (fallback: ");
                    text.push_str(reason);
                    text.push(')');
                }
                text
            }
        }
    }
}

#[cfg(target_arch = "wasm32")]
mod boot {
    use super::GraphicsBackend;
    use super::app::HexuUiWebApp;
    use super::url_util::{
        RendererPreference, resolve_initial_theme, resolve_initial_ws_url,
        resolve_renderer_preference, wants_demo,
    };
    use crate::theme::ThemeKind;
    use wasm_bindgen::JsCast;
    use wasm_bindgen::prelude::*;
    use web_sys::{Document, HtmlCanvasElement, WebGl2RenderingContext, WebglDebugRendererInfo};

    fn browser_has_webgpu(window: &web_sys::Window) -> bool {
        let nav = window.navigator();
        js_sys::Reflect::get(&nav, &JsValue::from_str("gpu"))
            .ok()
            .is_some_and(|val| !val.is_undefined() && !val.is_null())
    }

    fn get_canvas(document: &Document, canvas_id: &str) -> Result<HtmlCanvasElement, JsValue> {
        document
            .get_element_by_id(canvas_id)
            .ok_or_else(|| JsValue::from_str(&format!("Canvas element #{canvas_id} not found")))?
            .dyn_into::<HtmlCanvasElement>()
            .map_err(|_| JsValue::from_str(&format!("Element #{canvas_id} is not a <canvas>")))
    }

    fn recreate_canvas(document: &Document, canvas_id: &str) -> Result<HtmlCanvasElement, JsValue> {
        let old = get_canvas(document, canvas_id)?;
        let fresh: HtmlCanvasElement = document.create_element("canvas")?.dyn_into()?;
        fresh.set_id(canvas_id);
        for attr in ["aria-label", "tabindex", "class", "role"] {
            if let Some(value) = old.get_attribute(attr) {
                let _ = fresh.set_attribute(attr, &value);
            }
        }
        if let Some(parent) = old.parent_node() {
            parent.replace_child(&fresh, &old)?;
        }
        Ok(fresh)
    }

    fn configure_fast_webgl2(canvas: &HtmlCanvasElement) -> Option<String> {
        let attrs = js_sys::Object::new();
        let _ = js_sys::Reflect::set(&attrs, &JsValue::from_str("alpha"), &JsValue::FALSE);
        let _ = js_sys::Reflect::set(&attrs, &JsValue::from_str("antialias"), &JsValue::FALSE);
        let _ = js_sys::Reflect::set(&attrs, &JsValue::from_str("depth"), &JsValue::FALSE);
        let _ = js_sys::Reflect::set(&attrs, &JsValue::from_str("stencil"), &JsValue::FALSE);
        let _ = js_sys::Reflect::set(
            &attrs,
            &JsValue::from_str("preserveDrawingBuffer"),
            &JsValue::FALSE,
        );
        let _ = js_sys::Reflect::set(
            &attrs,
            &JsValue::from_str("powerPreference"),
            &JsValue::from_str("high-performance"),
        );

        let gl: WebGl2RenderingContext = canvas
            .get_context_with_context_options("webgl2", &attrs)
            .ok()
            .flatten()?
            .dyn_into()
            .ok()?;

        if let Ok(Some(ext)) = gl.get_extension("WEBGL_debug_renderer_info")
            && let Ok(val) = gl.get_parameter(WebglDebugRendererInfo::UNMASKED_RENDERER_WEBGL)
            && let Some(name) = val.as_string()
        {
            let _ = ext;
            if !name.trim().is_empty() {
                return Some(name);
            }
        }
        gl.get_parameter(WebGl2RenderingContext::RENDERER)
            .ok()
            .and_then(|v| v.as_string())
            .filter(|s| !s.trim().is_empty())
    }

    fn make_webgpu_options() -> eframe::WebOptions {
        let mut setup = egui_wgpu::WgpuSetupCreateNew::without_display_handle();
        setup.instance_descriptor.backends = wgpu::Backends::BROWSER_WEBGPU;
        let mut options = eframe::WebOptions::default();
        options.renderer = eframe::Renderer::Wgpu;
        options.dithering = false;
        options.wgpu_options.wgpu_setup = egui_wgpu::WgpuSetup::CreateNew(setup);
        options
    }

    fn make_webgl2_options() -> eframe::WebOptions {
        let mut options = eframe::WebOptions::default();
        options.renderer = eframe::Renderer::Glow;
        options.webgl_context_option = eframe::WebGlContextOption::WebGl2;
        options.dithering = false;
        options
    }

    fn js_value_to_string(err: &JsValue) -> String {
        err.as_string().unwrap_or_else(|| format!("{err:?}"))
    }

    async fn start_webgpu(
        canvas: HtmlCanvasElement,
        initial_url: String,
        demo: bool,
        theme: ThemeKind,
    ) -> Result<String, JsValue> {
        let runner = eframe::WebRunner::new();
        let result = runner
            .start(
                canvas,
                make_webgpu_options(),
                Box::new(move |cc| {
                    let adapter = cc
                        .wgpu_render_state
                        .as_ref()
                        .map(|rs| rs.adapter.get_info().name)
                        .filter(|name| !name.trim().is_empty());
                    let backend = GraphicsBackend::WebGpu { adapter };
                    Ok(Box::new(HexuUiWebApp::new(cc, backend, initial_url, demo, theme)))
                }),
            )
            .await;

        match result {
            Ok(()) => Ok(GraphicsBackend::WebGpu { adapter: None }
                .short_label()
                .to_owned()),
            Err(err) => {
                runner.destroy();
                Err(err)
            }
        }
    }

    async fn start_webgl2(
        canvas: HtmlCanvasElement,
        initial_url: String,
        demo: bool,
        theme: ThemeKind,
        fallback_reason: Option<String>,
    ) -> Result<String, JsValue> {
        let gl_renderer = configure_fast_webgl2(&canvas);
        let runner = eframe::WebRunner::new();
        let backend = GraphicsBackend::WebGl2 {
            renderer: gl_renderer,
            fallback_reason,
        };
        let backend_label = backend.short_label().to_owned();

        let result = runner
            .start(
                canvas,
                make_webgl2_options(),
                Box::new(move |cc| {
                    Ok(Box::new(HexuUiWebApp::new(cc, backend, initial_url, demo, theme)))
                }),
            )
            .await;

        match result {
            Ok(()) => Ok(backend_label),
            Err(err) => {
                runner.destroy();
                Err(err)
            }
        }
    }

    /// Starts full desktop hexu-ui in the browser on the given `<canvas>` element ID.
    ///
    /// Defaults to fast opaque WebGL2 (`glow`), falling back to WebGPU if WebGL2 is unavailable.
    /// Respects `?renderer=webgpu|webgl2`, `?demo`, `?url=ws(s)://...`, and `?theme=<name>`.
    #[wasm_bindgen]
    pub async fn start_hexu_ui_web(canvas_id: &str) -> Result<String, JsValue> {
        eframe::WebLogger::init(log::LevelFilter::Warn).ok();

        let window = web_sys::window().ok_or_else(|| JsValue::from_str("No browser Window"))?;
        let document = window
            .document()
            .ok_or_else(|| JsValue::from_str("No browser Document"))?;

        let location = window.location();
        let protocol = location.protocol().unwrap_or_default();
        let host = location.host().unwrap_or_default();
        let search = location.search().unwrap_or_default();

        let initial_url = resolve_initial_ws_url(&protocol, &host, &search);
        let preference = resolve_renderer_preference(&search);
        let demo = wants_demo(&search);
        let initial_theme = resolve_initial_theme(&search);
        let has_webgpu = browser_has_webgpu(&window);

        if preference == RendererPreference::WebGpuOnly {
            if !has_webgpu {
                return Err(JsValue::from_str(
                    "WebGPU was requested via ?renderer=webgpu, but navigator.gpu is unavailable in this browser.",
                ));
            }
            let canvas = get_canvas(&document, canvas_id)?;
            return start_webgpu(canvas, initial_url, demo, initial_theme)
                .await
                .map_err(|err| {
                    JsValue::from_str(&format!(
                        "WebGPU initialization failed (fallback disabled by ?renderer=webgpu): {}",
                        js_value_to_string(&err)
                    ))
                });
        }

        let canvas = get_canvas(&document, canvas_id)?;
        match start_webgl2(canvas, initial_url.clone(), demo, initial_theme, None).await {
            Ok(label) => Ok(label),
            Err(gl_err) => {
                if preference == RendererPreference::WebGl2Only {
                    return Err(JsValue::from_str(&format!(
                        "WebGL2 initialization failed (fallback disabled by ?renderer=webgl2): {}",
                        js_value_to_string(&gl_err)
                    )));
                }
                if !has_webgpu {
                    return Err(JsValue::from_str(&format!(
                        "WebGL2 initialization failed and WebGPU (navigator.gpu) is unavailable in this browser: {}",
                        js_value_to_string(&gl_err)
                    )));
                }
                let gl_msg = js_value_to_string(&gl_err);
                log::warn!("WebGL2 unavailable, falling back to WebGPU: {gl_msg}");
                let fresh = recreate_canvas(&document, canvas_id)?;
                start_webgpu(fresh, initial_url, demo, initial_theme)
                    .await
                    .map_err(|gpu_err| {
                        JsValue::from_str(&format!(
                            "WebGL2 failed ({gl_msg}); WebGPU fallback also failed ({})",
                            js_value_to_string(&gpu_err)
                        ))
                    })
            }
        }
    }
}

#[cfg(target_arch = "wasm32")]
pub use boot::start_hexu_ui_web;

#[cfg(test)]
mod tests {
    use super::GraphicsBackend;

    #[test]
    fn graphics_backend_labels_and_details() {
        let webgpu = GraphicsBackend::WebGpu {
            adapter: Some("Apple M3".to_owned()),
        };
        assert_eq!(webgpu.short_label(), "WebGPU");
        assert_eq!(webgpu.detail_text(), "Apple M3, WebGPU");

        let webgpu_anon = GraphicsBackend::WebGpu {
            adapter: Some(String::new()),
        };
        assert_eq!(webgpu_anon.detail_text(), "WebGPU");

        let webgl = GraphicsBackend::WebGl2 {
            renderer: Some("ANGLE (Metal)".to_owned()),
            fallback_reason: Some("no adapter".to_owned()),
        };
        assert_eq!(webgl.short_label(), "WebGL2");
        assert_eq!(
            webgl.detail_text(),
            "ANGLE (Metal), WebGL2 (fallback: no adapter)"
        );

        let webgl_plain = GraphicsBackend::WebGl2 {
            renderer: Some("   ".to_owned()),
            fallback_reason: Some("  \t ".to_owned()),
        };
        assert_eq!(webgl_plain.detail_text(), "WebGL2");
    }
}
