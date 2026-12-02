//! DOM target query for the CEF OSR backend.
//!
//! CEF polls the live DOM from the page's V8 context through the renderer
//! process message bridge (see `cef_backend.rs`). The query returns a stable
//! per-document id, viewport-space boxes, visibility verdicts, overflow
//! clipping, scroll truth and document extents; Rust parses it as JSON.
//!
//! Polling is deliberate: the DOM cannot notify us without a network ping or
//! a renderer-side observer bridge, and the 350ms CEF cadence plus reseed on
//! D-pad jumps keeps targets fresh without per-mutation traffic.

use crate::browser::cursor::FocusKind;

/// One-shot event-loop probe: arms timers, rAF, and an IntersectionObserver
/// so a later read can tell whether page JS task sources are running.
pub const PROBE_ARM_JS: &str = r###"(function(){
  try {
    window.__sdsc_loop = {timer: 0, raf: 0, io: 0};
    setTimeout(function(){ window.__sdsc_loop.timer = 1; }, 100);
    requestAnimationFrame(function(){ window.__sdsc_loop.raf = 1; });
    var t = document.body || document.documentElement;
    if (t) { new IntersectionObserver(function(){ window.__sdsc_loop.io = 1; }).observe(t); }
  } catch (e) {}
  return 'armed';
})()"###;

/// Compiled-in DOM query body. Loaded from `dom_query.js` so the JS can be
/// edited as a real JS file; the binary embeds it via `include_str!`.
pub const DOM_QUERY_BODY: &str = include_str!("dom_query.js");

static DOM_QUERY_INSTALL_JS: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    format!(
        "window.__sdsc_dom_query=function(__sdsc_cx,__sdsc_cy,__sdsc_cc,__sdsc_v){{var __sdsc_obj={DOM_QUERY_BODY};return JSON.stringify(__sdsc_obj);}};"
    )
});

/// Install the persistent DOM query function into the current V8 context.
/// Called once per main-frame context creation; polls then use
/// [`dom_query_call_js`] for a tiny eval instead of sending the full body.
pub fn dom_query_install_js() -> &'static str {
    &DOM_QUERY_INSTALL_JS
}

/// Tiny per-poll call into the pre-installed DOM query function. `center` is
/// the pad cursor in viewport px (or `None`): candidates beyond 500px of it
/// are culled — except the nearest target in each direction, so arrow-key
/// jumps always have somewhere to go. `None` keeps everything. `epoch` bumps
/// whenever the DOM (or anything affecting visibility) may have changed; the
/// in-page visibility verdict cache resets on mismatch.
pub fn dom_query_call_js(center: Option<(f32, f32)>, epoch: u64) -> String {
    let (cx, cy, on) = match center {
        Some((x, y)) => (format!("{x:.0}"), format!("{y:.0}"), "true"),
        None => ("0".to_string(), "0".to_string(), "false"),
    };
    format!("window.__sdsc_dom_query({cx},{cy},{on},{epoch})")
}

/// Full query script (install + call). Used as a robust fallback when the
/// pre-installed function is missing in the renderer context.
pub fn dom_query_js(center: Option<(f32, f32)>, epoch: u64) -> String {
    let call = dom_query_call_js(center, epoch);
    format!("{}{}", dom_query_install_js(), call)
}

pub fn dom_kind(tag: &str, role: &str, typ: &str) -> FocusKind {
    match role {
        "link" | "doc-backlink" => return FocusKind::Link,
        "button"
        | "menuitem"
        | "tab"
        | "switch"
        | "checkbox"
        | "radio"
        | "menuitemcheckbox"
        | "menuitemradio"
        | "menu-listbox-option"
        | "option" => return FocusKind::Button,
        "textbox" | "searchbox" | "combobox" => return FocusKind::Field,
        _ => {}
    }
    match tag {
        "a" => FocusKind::Link,
        "button" => FocusKind::Button,
        "textarea" | "select" => FocusKind::Field,
        "input" => match typ {
            "checkbox" | "radio" | "submit" | "button" | "reset" | "image" | "color" | "range" => {
                FocusKind::Button
            }
            _ => FocusKind::Field,
        },
        _ => FocusKind::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_is_a_json_string_and_covers_controls() {
        let js = dom_query_js(Some((10.0, 20.0)), 7);
        assert!(js.contains("JSON.stringify"));
        assert!(js.contains("__sdsc_click"));
        assert!(js.contains("window.__sdsc_dom_query(10,20,true,7)"));
        assert!(js.contains("role=\"button\""));
        assert!(js.contains("role=\"option\""));
        assert!(js.contains("[tabindex=\"0\"]"));
        assert!(js.contains("isContentEditable"));
        assert!(js.contains("ae: aeInfo"));
        assert_eq!(dom_kind("div", "option", ""), FocusKind::Button);
        assert_eq!(dom_kind("a", "", ""), FocusKind::Link);
        assert_eq!(dom_kind("input", "", "text"), FocusKind::Field);

        let call = dom_query_call_js(Some((10.0, 20.0)), 7);
        assert_eq!(call, "window.__sdsc_dom_query(10,20,true,7)");
        let install = dom_query_install_js();
        assert!(install.contains("window.__sdsc_dom_query=function("));
        assert!(install.contains("__sdsc_click"));
    }

    #[test]
    fn directional_keep_uses_the_nearest_edge_not_the_centre() {
        // A container that spans the cursor has no forward direction; the
        // out-of-radius keep must score by edge gap so a real target (the
        // search field past 500px) still survives for the Rust jump.
        let js = dom_query_js(Some((1431.0, 295.0)), 0);
        assert!(js.contains("var ecx = nx - __sdsc_cx"));
        assert!(js.contains("if (ecx < 0) dirs.push(['left', -ecx, Math.abs(ecy)]);"));
        assert!(!js.contains("if (cdx < 0) dirs.push(['left', -cdx, Math.abs(cdy)]);"));
    }

    #[test]
    fn clip_walk_keeps_zero_area_ancestors() {
        let js = dom_query_js(None, 0);
        // Collapsed panes use `height:0`/`width:0` + overflow:hidden. Their
        // zero-area client rect must still intersect the child (and drop it),
        // not be skipped as a missing box.
        assert!(js.contains("if (bx1 >= bx0 && by1 >= by0) br ="));
        assert!(!js.contains("if (bx1 > bx0 && by1 > by0) br ="));
    }

    #[test]
    fn clip_walk_treats_html_body_as_viewport_scroller() {
        let js = dom_query_js(None, 0);
        // YouTube: html{overflow:visible} body{height:0;overflow-y:auto} makes
        // body the root scroller whose overflow propagates to the viewport.
        // Clipping against body's 0-height client rect drops every target.
        assert!(
            js.contains("var isRoot = (n === document.documentElement || n === document.body);")
        );
        assert!(js.contains("br = {x: 0, y: 0, width: vw, height: vh};"));
        // Inner overflow clipping must still use the element's own client rect.
        assert!(js.contains("var rs = n.getClientRects();"));
    }
}
