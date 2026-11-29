//! Fullscreen console-style presentation of the launcher.

use crate::persist::prefs::ImmersiveLayout;
use crate::ui::launcher::chrome::{
    empty_games_browse_prompt, footer_hint, immersive_game_hints, immersive_game_membership_label,
};
use crate::ui::launcher::mode::TransitionPhase;
use crate::ui::launcher::overlay;
use crate::ui::launcher::row::{game_subtitle_block, update_required_badge};
use crate::ui::launcher::settings::{edit_confirm_view, manual_add_view, replace_confirm_view};
use crate::ui::launcher::translate::backdrop_art;
use crate::ui::launcher::view::{
    LaunchStatus, LauncherMessage, LauncherRow, State, scan_status_chip, scan_status_stack,
};
use crate::ui::launcher::vstrip::{self, NEIGHBORS, StripMetrics, StripOrientation};
use crate::ui::scale::Scale;
use crate::ui::shader::{AmbientProgram, VignetteProgram};
use crate::ui::theme;
use iced::font::Weight;
use iced::widget::{Float, column, container, mouse_area, row, shader, space, stack, text};
use iced::{Alignment, Element, Fill, Font, Length, Padding, Vector};
use std::time::Instant;

const EDGE_PAD: f32 = 16.0;
/// ~1″ inset for the games strip from the left window edge (96 logical px / inch).
const STRIP_AFTER_BAR: f32 = 12.0;
/// Gap between the horizontal position rail and the footer hints island below it.
const BAR_ABOVE_FOOTER: f32 = 64.0;
/// Top spacing above the horizontal strip: minimum clock-capsule clearance.
///
/// The art-row lead ([`vstrip::horizontal_block_lead`]) stacks the centering
/// drop on top of this pad, so the visual top gap runs deeper while the rail
/// keeps its minimum gap below the titles.
const STRIP_TOP_PAD: f32 = vstrip::H_TOP_PAD;
/// Form-takeover card height cap (shared builder; confirms size to content).
const MODAL_CARD_MAX_H: f32 = 520.0;
/// Compact replace-confirm dialog width.
const REPLACE_CONFIRM_W: f32 = 440.0;
/// Save-guard dialog width (same compact card as the replace confirm).
const EDIT_CONFIRM_W: f32 = 440.0;

/// True when any veil covers the chrome. `Float` children render in the
/// window overlay layer, above every normal stack sibling, so a veiled screen
/// must flatten hint presses and stage scale or they stay lit above the scrim.
/// `shell_veil` is the App's shared enter/exit veil, which the Launcher does
/// not own; `veil` covers this surface's own transition.
fn chrome_flat(veil: f32, idle_veil: f32, settings_p: f32, shell_veil: f32) -> bool {
    veil > 0.001 || idle_veil > 0.001 || settings_p > 0.001 || shell_veil > 0.001
}

#[allow(clippy::too_many_arguments)]
pub fn view<'a>(
    state: &'a State,
    now: Instant,
    clock_enabled: bool,
    stage_h: f32,
    stage_w: f32,
    settings_snapshot: &crate::ui::launcher::settings::LauncherSettingsSnapshot,
    immersive_layout: ImmersiveLayout,
    paused: bool,
    shell_veil: f32,
    #[cfg(debug_assertions)] debug_bounds: bool,
) -> Element<'a, LauncherMessage> {
    let veil = transition_top_veil(state, now);
    let idle_veil = state.idle_dim_amount(now);
    let settings_p = state.settings.progress(now);
    let flat = chrome_flat(veil, idle_veil, settings_p, shell_veil);
    // Chrome stays fully lit; one top veil handles the enter (no per-panel dims).
    let program = AmbientProgram::new(state.ambient_time, 0.0, 0.0, 1.0).animate(paused);
    let atmosphere = shader(program).width(Fill).height(Fill);

    // Debug R3 hide: pure ambient background, no chrome at all (tuning panel
    // included). Matches the standalone preview window layer for layer.
    #[cfg(debug_assertions)]
    if state.ambient_tune_open && state.ambient_tune_hide_chrome {
        return stack![
            atmosphere,
            shader(VignetteProgram::new(0.55)).width(Fill).height(Fill),
        ]
        .width(Fill)
        .height(Fill)
        .into();
    }

    // The stage always stays mounted: both dialogs (manual form, replace
    // confirm) are wash + card overlays layered further below, sharing the
    // overlay builder, so the games strip stays visible behind them.
    let body: Element<'_, LauncherMessage> = stage_view(
        state,
        now,
        flat,
        stage_h,
        stage_w,
        immersive_layout,
        paused,
        #[cfg(debug_assertions)]
        debug_bounds,
    );
    #[cfg(debug_assertions)]
    let body = crate::ui::debug_bounds::wrap(body, debug_bounds);

    let footer_capsule = container(footer_hint(state, flat))
        .padding(Padding {
            top: 6.0,
            right: 16.0,
            bottom: 6.0,
            left: 16.0,
        })
        .style(theme::immersive_footer_pill);

    // Full-bleed stage; footer hints overlay the bottom. Under the
    // replace-confirm modal the island keeps its (inert) browse hints —
    // `footer_hint` has no modal arm, and ownership forces idle press
    // visuals — while the card owns the only live Proceed/Cancel row.
    #[cfg(debug_assertions)]
    let diag: Element<'_, LauncherMessage> = crate::ui::launcher::chrome::diag_report_bar();
    #[cfg(not(debug_assertions))]
    let diag: Element<'_, LauncherMessage> = space().height(Length::Fixed(0.0)).into();
    let footer_overlay: Element<'_, LauncherMessage> = column![
        space().height(Fill),
        diag,
        container(footer_capsule)
            .width(Fill)
            .center_x(Fill)
            .padding(Padding {
                top: 0.0,
                right: EDGE_PAD,
                bottom: 10.0,
                left: EDGE_PAD,
            }),
    ]
    .width(Fill)
    .height(Fill)
    .into();
    #[cfg(debug_assertions)]
    let footer_overlay: Element<'_, LauncherMessage> =
        crate::ui::debug_bounds::wrap(footer_overlay, debug_bounds);

    let mut chrome_layers: Vec<Element<'_, LauncherMessage>> = vec![body, footer_overlay];
    if clock_enabled {
        // Center-top clock widget (system locale time). Digits carry no descenders,
        // so the font line box holds empty descender space below the baseline and
        // the glyphs sit ~1px high: top padding runs 1px deeper to compensate
        // (optical centering; total capsule height is unchanged).
        let clock_capsule = container(
            text(crate::ui::launcher::clock::clock_text().to_ascii_uppercase())
                .size(18.0)
                .color(theme::alpha(theme::INK, 0.72)),
        )
        .padding(Padding {
            top: 7.0,
            right: 16.0,
            bottom: 5.0,
            left: 16.0,
        })
        .style(theme::immersive_footer_pill);
        let clock_overlay: Element<'_, LauncherMessage> = column![
            container(clock_capsule)
                .width(Fill)
                .center_x(Fill)
                .padding(Padding {
                    top: 10.0,
                    right: EDGE_PAD,
                    bottom: 0.0,
                    left: EDGE_PAD,
                }),
            space().height(Fill),
        ]
        .width(Fill)
        .height(Fill)
        .into();
        #[cfg(debug_assertions)]
        let clock_overlay: Element<'_, LauncherMessage> =
            crate::ui::debug_bounds::wrap(clock_overlay, debug_bounds);
        chrome_layers.push(clock_overlay);
    }
    let chrome_status = state.chrome_load_status(now);
    if !chrome_status.is_empty() {
        // Clip flush to the window bottom-right; height grows with the status rail.
        let chip_h = 28.0;
        let bottom_inset = 16.0;
        let chips: Vec<_> = chrome_status
            .iter()
            .copied()
            .map(|visual| {
                let chip = scan_status_chip(chip_h, 18.0, now, visual);
                (visual, chip)
            })
            .collect();
        let scan_overlay: Element<'_, LauncherMessage> = column![
            space().height(Fill),
            container(scan_status_stack(chips, chip_h, bottom_inset))
                .width(Fill)
                .padding(Padding {
                    top: 0.0,
                    right: EDGE_PAD,
                    bottom: 0.0,
                    left: 0.0,
                }),
        ]
        .width(Fill)
        .height(Fill)
        .into();
        #[cfg(debug_assertions)]
        let scan_overlay = crate::ui::debug_bounds::wrap(scan_overlay, debug_bounds);
        chrome_layers.push(scan_overlay);
    }

    let chrome = stack(chrome_layers).width(Fill).height(Fill);
    let base = stack![atmosphere, chrome].width(Fill).height(Fill);

    // Clicks the stage does not claim act like PS: dismiss the shell.
    let backdrop = mouse_area(container(space()).width(Fill).height(Fill))
        .on_press(LauncherMessage::Backdrop)
        .interaction(iced::mouse::Interaction::Pointer);
    let mut layers: Vec<Element<'_, LauncherMessage>> = vec![backdrop.into(), base.into()];
    // Dialogs keep the stage mounted behind their dims so they read as
    // overlays, not screen swaps.
    // Dialog overlays (manual form, replace confirm, save guard on top):
    // shared wash + card over the live stage, with a wash-fade + centered
    // 0→1 scale enter/exit tween. Layout always reserves the full-size card
    // (see `ui::scale`), so nothing reflows; the wrapper never changes
    // shape mid-tween (no remount flash). Above chrome, below
    // drawer/tuning/idle/ceremony. Clicks never reach the dimmed stage:
    // replace/manual washes dismiss (same as Cancel), the save-guard wash
    // and a second Cancel back out to edit — only Cross confirms the
    // discard. Each card absorbs.
    if state.manual_add.is_some() {
        let mp = state.manual_progress(now).clamp(0.0, 1.0);
        layers.push(overlay::wash(overlay::reveal(mp), LauncherMessage::Close));
        layers.push(overlay::centered(Scale::new(
            overlay::click_shield(
                overlay::dialog_card(
                    manual_add_view(state),
                    Length::Shrink,
                    Some(MODAL_CARD_MAX_H),
                ),
                LauncherMessage::Noop,
            ),
            mp,
        )));
    }
    if state.replace_confirm.is_some() {
        let rp = state.replace_progress(now).clamp(0.0, 1.0);
        layers.push(overlay::wash(overlay::reveal(rp), LauncherMessage::Close));
        layers.push(overlay::centered(Scale::new(
            overlay::click_shield(
                overlay::dialog_card(
                    replace_confirm_view(state),
                    Length::Fixed(REPLACE_CONFIRM_W),
                    None,
                ),
                LauncherMessage::Noop,
            ),
            rp,
        )));
    }
    if state.edit_confirm.is_some() {
        let ep = state.edit_confirm_progress(now).clamp(0.0, 1.0);
        layers.push(overlay::wash(
            overlay::reveal(ep),
            LauncherMessage::DismissEditConfirm,
        ));
        layers.push(overlay::centered(Scale::new(
            overlay::click_shield(
                overlay::dialog_card(
                    edit_confirm_view(state),
                    Length::Fixed(EDIT_CONFIRM_W),
                    None,
                ),
                LauncherMessage::Noop,
            ),
            ep,
        )));
    }
    // Settings drawer slide-out: while the drawer travels in, the island
    // slides off the right edge on the drawer's eased travel clock.
    // `Float` offsets paint without touching layout, so nothing reflows; the
    // slide clears the full drawer width plus its edge inset.
    if state.settings.visible(now) {
        layers.push(crate::ui::launcher::settings::immersive_drawer(
            state,
            settings_snapshot,
            settings_p,
            #[cfg(debug_assertions)]
            debug_bounds,
        ));
    }
    // Debug tuning panel above chrome (drawer stays closed while it is open).
    // Same stacking discipline as the drawer: chrome never remounts.
    #[cfg(debug_assertions)]
    if state.ambient_tune_open && !state.ambient_tune_hide_chrome {
        layers.push(crate::ui::launcher::ambient_tune::tuning_overlay(state));
    }
    // Idle/sleep wash sits above settings; ceremony veil stays on top.
    if idle_veil > 0.001 {
        layers.push(
            container(space())
                .width(Fill)
                .height(Fill)
                .style(theme::immersive_dim(idle_veil))
                .into(),
        );
    }
    if veil > 0.001 {
        layers.push(
            container(space())
                .width(Fill)
                .height(Fill)
                .style(theme::immersive_dim(veil))
                .into(),
        );
    }
    stack(layers).width(Fill).height(Fill).into()
}

/// Full-bleed enter veil — capped ease-in-out while the splash syncs.
fn transition_top_veil(state: &State, now: Instant) -> f32 {
    match state.transition_phase.map(|(p, _)| p) {
        Some(TransitionPhase::EnterImmersive) => state.enter_veil_amount(now),
        _ => 0.0,
    }
}

fn stage_backdrop_layers<'a>(
    state: &'a State,
    now: Instant,
    paused: bool,
) -> Vec<Element<'a, LauncherMessage>> {
    let selected = state.game_selected.min(state.rows.len().saturating_sub(1));
    let mut layers: Vec<Element<'_, LauncherMessage>> = Vec::new();
    // Dim tracks splash opacity so ambient→art does not pop a full wash.
    let mut dim_amount = 0.0_f32;
    let incoming = state
        .rows
        .get(selected)
        .and_then(|row| row.backdrop_icon())
        .and_then(|art| {
            state
                .backdrop_incoming_motion(now)
                .map(|(opacity, scale, ox, oy, elapsed_ms, fade)| {
                    (art, opacity, scale, ox, oy, elapsed_ms, fade)
                })
        });

    let incoming_opaque = incoming
        .as_ref()
        .is_some_and(|(_, opacity, ..)| *opacity >= 0.99);
    if !incoming_opaque
        && let Some((key, opacity, scale, ox, oy)) = state.backdrop_outgoing_visual(now)
        && let Some(art) = state.backdrop_icon_for_key(key)
    {
        // Parked pose stays frozen (scale + pan) — resetting pan looked like a navigate glitch.
        layers.push(backdrop_layer(
            art,
            opacity,
            scale,
            ox,
            oy,
            None,
            None,
            now,
            state.reduced_motion,
        ));
        dim_amount = dim_amount.max(opacity);
    }

    if let Some((art, opacity, scale, ox, oy, elapsed_ms, fade)) = incoming {
        layers.push(backdrop_layer(
            art,
            opacity,
            scale,
            ox,
            oy,
            (!paused).then_some(elapsed_ms),
            (!paused).then_some(fade).flatten(),
            now,
            state.reduced_motion,
        ));
        dim_amount = dim_amount.max(opacity);
    }

    if dim_amount > 0.01 {
        layers.push(
            container(space())
                .width(Fill)
                .height(Fill)
                .style(theme::immersive_dim(0.58 * dim_amount))
                .into(),
        );
    }

    // Soft rectangular edge vignette over atmosphere/splash only — games strip,
    // footer, settings, and status chips paint above this stack.
    layers.push(
        shader(VignetteProgram::new(0.55))
            .width(Fill)
            .height(Fill)
            .into(),
    );

    layers
}

#[allow(clippy::too_many_arguments)]
fn backdrop_layer(
    art: crate::ui::launcher::view::LauncherIcon,
    opacity: f32,
    scale: f32,
    ox_norm: f32,
    oy_norm: f32,
    animated_ms: Option<u64>,
    fade: Option<crate::ui::launcher::translate::ArtFade>,
    now: Instant,
    reduced_motion: bool,
) -> Element<'static, LauncherMessage> {
    // One-shot Cover draw: zoom then pan inside headroom, clipped to the stage.
    // (Translating an iced Image after its own bounds-clip reveals black edges.)
    match animated_ms {
        Some(base_ms) => crate::ui::launcher::translate::backdrop_art_animated(
            art.0,
            opacity,
            scale,
            ox_norm,
            oy_norm,
            reduced_motion,
            now,
            base_ms,
            fade,
        )
        .into(),
        None => backdrop_art(art.0, opacity, scale, ox_norm, oy_norm).into(),
    }
}

#[allow(clippy::too_many_arguments)]
fn stage_view<'a>(
    state: &'a State,
    now: Instant,
    flat: bool,
    stage_h: f32,
    stage_w: f32,
    immersive_layout: ImmersiveLayout,
    paused: bool,
    #[cfg(debug_assertions)] debug_bounds: bool,
) -> Element<'a, LauncherMessage> {
    let scale = crate::ui::motion::movement_scale(1.0, state.reduced_motion);

    // Backdrop lives in the games stage, not the full window.
    // A layout change slides the old orientation out along its scroll axis
    // while fading it; the orientation swaps at the midpoint, then the new one
    // slides in from the opposite side while fading back in.
    let (transition_layout, transition_opacity, transition_dx, transition_dy) =
        state.layout_transition_visual(immersive_layout, now);
    let list_op = (state.games_list_opacity(now) * transition_opacity).clamp(0.0, 1.0);
    // Debug tuning hides splash art (WYSIWYG ambience) but keeps the stage
    // vignette so the layer matches the standalone preview exactly.
    // Untuned paths are untouched (including the art-less cold-load stage).
    let mut stage_layers = if state.ambient_tuning_active() {
        vec![
            shader(VignetteProgram::new(0.55))
                .width(Fill)
                .height(Fill)
                .into(),
        ]
    } else if list_op > 0.01 {
        stage_backdrop_layers(state, now, paused)
    } else {
        Vec::new()
    };
    if list_op > 0.01 {
        let strip: Element<'_, LauncherMessage> =
            games_stage(state, now, stage_h, stage_w, list_op, transition_layout);
        #[cfg(debug_assertions)]
        let strip = crate::ui::debug_bounds::wrap(strip, debug_bounds);
        // Float paints above veils — skip the slide while flattening;
        // sub-pixel offsets skip the extra layer. No scale
        // punch: the directional travel carries the motion.
        let strip: Element<'_, LauncherMessage> = if !flat
            && (transition_dx.abs() >= 0.5 || transition_dy.abs() >= 0.5)
        {
            container(
                Float::new(strip)
                    .translate(move |_bounds, _viewport| Vector::new(transition_dx, transition_dy)),
            )
            .width(Fill)
            .height(Fill)
            .center_x(Fill)
            .center_y(Fill)
            .style(theme::immersive_stage)
            .into()
        } else {
            strip
        };
        stage_layers.push(strip);
    }
    let stage = stack(stage_layers).width(Fill).height(Fill);

    // Float paints above the enter/exit veil — skip scale while flattening.
    let scaled_stage: Element<'_, LauncherMessage> = if flat || (scale - 1.0).abs() < 0.001 {
        container(stage)
            .width(Fill)
            .height(Fill)
            .style(theme::immersive_stage)
            .into()
    } else {
        container(Float::new(stage).scale(scale))
            .width(Fill)
            .height(Fill)
            .center_x(Fill)
            .center_y(Fill)
            .style(theme::immersive_stage)
            .into()
    };

    let layers: Vec<Element<'_, LauncherMessage>> = vec![scaled_stage];

    stack(layers).width(Fill).height(Fill).into()
}

fn games_stage(
    state: &State,
    now: Instant,
    stage_h: f32,
    stage_w: f32,
    list_opacity: f32,
    immersive_layout: ImmersiveLayout,
) -> Element<'_, LauncherMessage> {
    if state.rows.is_empty() {
        return empty_games(state);
    }

    let list_opacity = list_opacity.clamp(0.0, 1.0);
    let orientation = match immersive_layout {
        ImmersiveLayout::Vertical => StripOrientation::Vertical,
        ImmersiveLayout::Horizontal => StripOrientation::Horizontal,
    };
    let metrics = match immersive_layout {
        ImmersiveLayout::Vertical => vstrip::metrics_for_height(stage_h),
        ImmersiveLayout::Horizontal => vstrip::metrics_for_width(stage_w, stage_h),
    };
    // Horizontal shows as many neighbors as fit the stage width (up to MAX);
    // vertical keeps the fixed 5-item strip.
    let neighbors = match immersive_layout {
        ImmersiveLayout::Vertical => NEIGHBORS,
        ImmersiveLayout::Horizontal => vstrip::neighbors_for_width(stage_w, metrics.center_w),
    };
    let selected = state.game_selected.min(state.rows.len().saturating_sub(1));
    let visual = state.strip_scroll(now);
    let len = state.rows.len();

    let mut items = Vec::with_capacity((neighbors * 2 + 1).max(0) as usize);
    for delta in -neighbors..=neighbors {
        let Some((idx, dist)) = vstrip::visual_slot(visual, delta, len) else {
            continue;
        };
        let scale = vstrip::scale_at_distance(dist);
        let fade = vstrip::opacity_at_distance(dist) * list_opacity;
        let row = &state.rows[idx];
        let selected_slot = idx == selected;
        // Integer offset from the selection: stable across the scroll
        // animation (unlike the fractional `dist`). Outer peeks (|offset|
        // >= 2) render their title + meta at their own art width (see
        // `strip_slot_stacked`), so every visible cover carries its labels.
        let sel_offset = idx as isize - selected as isize;
        // The cue box crossfades with the strip scroll (see
        // `State::hero_overlay_alpha`): the target fades in on arrival, the
        // departed slot fades out, pass-through slots stay quiet.
        let overlay_alpha = state.hero_overlay_alpha(idx, selected, dist, list_opacity);
        let overlay = if overlay_alpha > 0.01 {
            Some((hero_hint_overlay(row, state, overlay_alpha), overlay_alpha))
        } else {
            None
        };
        items.push((
            dist,
            strip_slot(
                row,
                selected_slot,
                state.editing,
                scale,
                fade,
                &metrics,
                overlay,
                orientation,
                sel_offset,
                dist,
            ),
        ));
    }

    let strip = vstrip::vstrip(metrics, items).orientation(orientation);
    let strip = match immersive_layout {
        ImmersiveLayout::Vertical => strip.width(Length::Fixed(metrics.slot_w)).height(Fill),
        ImmersiveLayout::Horizontal => strip.width(Fill).height(Length::Fixed(metrics.slot_h)),
    };

    let mode = state.games_section_mode();

    let bar = crate::ui::launcher::position::view(crate::ui::launcher::position::BarSpec {
        labels: crate::ui::launcher::position::labels(mode),
        visual: state.position_section_visual(now),
        reveal: list_opacity,
        show_opacity: state.position_bar_opacity(now),
        slide: state.position_bar_slide(now),
        motion: state.position_bar_motion(),
        orientation,
    });

    match immersive_layout {
        ImmersiveLayout::Vertical => {
            // Titles sit beside heroes; Launch/Close/edit cues overlay the selected capsule.
            row![
                container(bar).padding(Padding {
                    top: 0.0,
                    right: 0.0,
                    bottom: 0.0,
                    left: EDGE_PAD,
                }),
                container(strip).padding(Padding {
                    top: 0.0,
                    right: 0.0,
                    bottom: 0.0,
                    left: STRIP_AFTER_BAR,
                }),
                space().width(Fill),
            ]
            .spacing(0)
            .width(Fill)
            .height(Fill)
            .into()
        }
        ImmersiveLayout::Horizontal => {
            // Art-row-first anchoring: the strip top sits at `lead` so the ART
            // ROW centers between the screen top and the rail. Every slot —
            // the selection included — is art + its in-slot title/meta, so
            // the strip *is* the block (no separate title layer to stack) and
            // the rail keeps its minimum gap under the in-slot titles.
            let block_h = metrics.slot_h;
            let region_h =
                (stage_h - (crate::ui::launcher::position::WIDTH + BAR_ABOVE_FOOTER)).max(1.0);
            let lead = vstrip::horizontal_block_lead(
                region_h,
                block_h,
                metrics.h_text_budget,
                STRIP_TOP_PAD,
                vstrip::H_TITLE_TO_BAR_MIN,
            );
            column![
                container(
                    column![
                        space().height(Length::Fixed(lead)),
                        strip,
                        space().height(Fill),
                    ]
                    .spacing(0)
                    .width(Fill)
                    .height(Fill),
                )
                .width(Fill)
                .height(Fill)
                .padding(Padding {
                    top: 0.0,
                    right: EDGE_PAD,
                    bottom: 0.0,
                    left: EDGE_PAD,
                }),
                container(bar).padding(Padding {
                    top: 0.0,
                    right: EDGE_PAD,
                    bottom: BAR_ABOVE_FOOTER,
                    left: EDGE_PAD,
                }),
            ]
            .spacing(0)
            .width(Fill)
            .height(Fill)
            .into()
        }
    }
}

/// Membership / Playing + face cues stacked on the selected hero art.
///
/// `alpha` (from [`State::hero_overlay_alpha`]) fades the whole box with the
/// strip scroll; layout is unchanged by it, so the fade never reflows art.
fn hero_hint_overlay<'a>(
    row: &'a LauncherRow,
    state: &'a State,
    alpha: f32,
) -> Element<'a, LauncherMessage> {
    let a = alpha.clamp(0.0, 1.0);
    let status = if state.editing {
        None
    } else {
        state.launch_status(&row.target)
    };
    let mut col = column![].spacing(10).align_x(Alignment::Center);
    if state.editing {
        col = col.push(immersive_game_membership_label(row, a));
    } else if status == Some(LaunchStatus::Closing) {
        col = col.push(
            text("Closing")
                .size(15.0)
                .color(theme::alpha(theme::MUTED, a)),
        );
    } else if status == Some(LaunchStatus::Launching) {
        col = col.push(
            text("Launching")
                .size(15.0)
                .color(theme::alpha(theme::ACCENT, a)),
        );
    } else if status == Some(LaunchStatus::Running) {
        col = col.push(
            text("Playing")
                .size(15.0)
                .color(theme::alpha(theme::ACCENT, a)),
        );
    }
    col = col.push(immersive_game_hints(row, state, a));
    col.into()
}

fn empty_games(state: &State) -> Element<'_, LauncherMessage> {
    let empty: Element<'_, LauncherMessage> = if state.editing {
        text("No installed Steam games — add a manual shortcut.")
            .size(22.0)
            .color(theme::MUTED)
            .into()
    } else {
        empty_games_browse_prompt(state, 22.0)
    };
    container(empty)
        .width(Fill)
        .height(Fill)
        .center_x(Fill)
        .center_y(Fill)
        .into()
}

#[allow(clippy::too_many_arguments)]
fn strip_slot<'a>(
    row: &'a LauncherRow,
    selected: bool,
    editing: bool,
    scale: f32,
    fade: f32,
    metrics: &StripMetrics,
    overlay: Option<(Element<'a, LauncherMessage>, f32)>,
    orientation: StripOrientation,
    sel_offset: isize,
    dist: f32,
) -> Element<'a, LauncherMessage> {
    let muted = editing && !row.in_catalog();
    let disabled = row.disabled && !editing;
    let dim = if disabled { 0.35 } else { 1.0 };
    let hero_ready = row.hero_ready();
    let capsule = strip_capsule(
        row,
        selected,
        muted || disabled,
        hero_ready,
        fade * dim,
        overlay,
    );

    // Explicit pixel size so vstrip scale actually enlarges the hero.
    // Inset smaller art so every capsule shares the selected art centerline.
    let max_art_w = metrics.center_w * metrics.selected_scale;
    let art_w = metrics.center_w * scale;
    let art_h = metrics.center_h * scale;

    if orientation == StripOrientation::Horizontal {
        // Every slot carries its in-slot title + meta — the selection and
        // the outer peeks included — so titles ride along with their card
        // like the vertical layout's side column (no separate full-width
        // crossfade layer). Outer peeks (`|offset| >= 2`) use their own
        // narrower art-width wrap + smaller type (see `strip_slot_stacked`)
        // so adjacent titles can never overlap; stages too short for the
        // text budget go art-only.
        let show_text = metrics.h_text_budget > 0.0;
        return strip_slot_stacked(
            row,
            muted,
            fade,
            dim,
            capsule,
            max_art_w,
            art_w,
            art_h,
            show_text,
            metrics.center_w,
            dist,
            sel_offset,
        );
    }

    let t = vstrip::title_selectionness(dist);
    let title_size = vstrip::v_title_size_at(dist);
    let text_w = vstrip::v_title_text_width_at(dist).max(1.0);
    // Weight has no fractional step in iced: flip mid-scroll where both sides
    // are near-identical sizes so the pop hides in the glide.
    let bold = t > 0.5;
    let title_alpha = if muted { 0.55 * fade } else { fade * dim };
    // Selected titles are large; pull back from pure white for less glare.
    let selected_rgb = theme::mix(theme::INK, theme::MUTED, 0.28);
    let base_rgb = theme::mix(theme::MUTED, selected_rgb, t);
    let title_color = theme::alpha(base_rgb, title_alpha * (0.85 + 0.15 * t));
    let title_string = if row.skeleton {
        "…".into()
    } else {
        row.title.clone()
    };

    let title = text(title_string)
        .size(title_size)
        .color(title_color)
        .font(Font {
            weight: if bold { Weight::Bold } else { Weight::Normal },
            ..Font::DEFAULT
        })
        .width(Length::Fixed(text_w))
        .align_x(Alignment::Start)
        .wrapping(iced::widget::text::Wrapping::Word);

    let sub_alpha = if muted { 0.55 * fade } else { fade * dim };
    let mut titles = column![title].spacing(6);
    // Stacked `Played:` / `Last played:` + optional Update pill.
    // Disabled rows show "Not installed" instead of meta.
    titles = titles.push(status_block(row, bold, muted, fade, sub_alpha, None));

    let label: Element<'_, LauncherMessage> = container(titles)
        .width(Fill)
        .height(Fill)
        .align_y(Alignment::Center)
        .padding(Padding {
            top: 0.0,
            right: 8.0,
            bottom: 0.0,
            left: 14.0,
        })
        .into();

    let inset = ((max_art_w - art_w) * 0.5).max(0.0);
    let body = row![
        space().width(Length::Fixed(inset)),
        container(capsule)
            .width(Length::Fixed(art_w))
            .height(Length::Fixed(art_h)),
        label,
    ]
    .spacing(0)
    .width(Fill)
    .height(Fill)
    .align_y(Alignment::Center);

    // Pad/keyboard navigate the strip — presentational slot (no mouse press/hover).
    container(body).width(Fill).height(Fill).into()
}

/// Meta under a game title: "Not installed", or `Played:` / `Last played:`
/// plus the Update pill. `fixed_w` centers the block in a fixed width: the art
/// width for horizontal slots (so adjacent slots cannot overlap); `None` keeps
/// the vertical side-column behavior (fill width, left-aligned).
fn status_block<'a>(
    row: &'a LauncherRow,
    selected: bool,
    muted: bool,
    fade: f32,
    sub_alpha: f32,
    fixed_w: Option<f32>,
) -> Element<'a, LauncherMessage> {
    let width = match fixed_w {
        Some(w) => Length::Fixed(w),
        None => Fill,
    };
    let align = match fixed_w {
        Some(_) => Alignment::Center,
        None => Alignment::Start,
    };
    if row.disabled {
        let meta_size = if selected { 16.0 } else { 14.0 };
        let not_installed = text("Not installed")
            .size(meta_size)
            .color(theme::alpha(theme::MUTED, 0.7 * fade));
        if fixed_w.is_some() {
            let label: Element<'_, LauncherMessage> =
                not_installed.width(width).align_x(Alignment::Center).into();
            return column![label].spacing(6).width(width).align_x(align).into();
        }
        return column![not_installed]
            .spacing(6)
            .width(width)
            .align_x(align)
            .into();
    }
    let show_meta = row
        .subtitle
        .as_ref()
        .is_some_and(|sub| !(row.update_required && sub.is_steam_fallback()));
    if !(show_meta || row.update_required) {
        return space().width(width).height(Length::Fixed(0.0)).into();
    }
    let meta_size = if selected { 16.0 } else { 14.0 };
    let mut status = column![].spacing(6).width(width).align_x(align);
    if show_meta && let Some(sub) = row.subtitle.as_ref() {
        let value_color = theme::alpha(theme::MUTED, sub_alpha);
        let label_color = theme::alpha(theme::MUTED, sub_alpha);
        // One shared subtitle block: horizontal slots center it under the
        // title, the vertical side column keeps it left-aligned.
        let sub_block = game_subtitle_block(sub, value_color, label_color, meta_size, align);
        status = status.push(sub_block);
    }
    if row.update_required {
        let badge: Element<'_, LauncherMessage> = update_required_badge(selected, muted, fade);
        if fixed_w.is_some() {
            status = status.push(container(badge).width(Fill).center_x(Fill));
        } else {
            status = status.push(badge);
        }
    }
    status.into()
}

/// Horizontal item: art on top with a small centered title + meta below it.
/// Every slot that shows text uses this same block — the selection, the
/// neighbors, and the outer peeks — so each title animates with its card
/// exactly like the others. Inner slots (`|offset| < 2`) share the same-wrap
/// neighbor bounds ([`vstrip::h_title_wrap_width_at`]); outer peeks use
/// their own narrower art-width wrap ([`vstrip::h_outer_wrap_width`]) at
/// [`vstrip::H_TITLE_OUTER_SIZE`] so adjacent titles can never overlap.
/// Titles wrap (`Wrapping::Word`) inside a per-slot fixed width keyed on the
/// stable integer offset, so breaks never reflow mid-scroll. `Weight` cannot
/// interpolate, so bold flips at the halfway point when both sides render
/// near-identical sizes. Launch/Close/edit cues still overlay the capsule
/// via `strip_capsule`.
#[allow(clippy::too_many_arguments)]
fn strip_slot_stacked<'a>(
    row: &'a LauncherRow,
    muted: bool,
    fade: f32,
    dim: f32,
    capsule: Element<'a, LauncherMessage>,
    max_art_w: f32,
    art_w: f32,
    art_h: f32,
    show_text: bool,
    center_w: f32,
    dist: f32,
    sel_offset: isize,
) -> Element<'a, LauncherMessage> {
    let art_w = art_w.max(1.0);
    let label: Element<'_, LauncherMessage> = if show_text {
        let title_string = if row.skeleton {
            "…".into()
        } else {
            row.title.clone()
        };
        // Continuous selectionness from the fractional scroll distance: size,
        // wrap width, and color ease with the art instead of popping on the
        // first frame (the old `selected: bool` flipped instantly while the
        // strip eased over ~200ms). Outer peeks keep their own narrower wrap
        // and smaller type throughout the glide (keyed on the integer offset,
        // which is stable across the animation).
        let outer = sel_offset.abs() >= 2;
        let t = vstrip::h_title_selectionness(dist);
        let wrap_w = if outer {
            vstrip::h_outer_wrap_width(center_w, sel_offset).max(1.0)
        } else {
            vstrip::h_title_wrap_width_at(center_w, dist).max(1.0)
        };
        let size = if outer {
            vstrip::H_TITLE_OUTER_SIZE
        } else {
            vstrip::h_title_size_at(dist)
        };
        // Weight has no fractional step in iced: flip mid-scroll where both
        // sides are near-identical sizes so the pop hides in the glide.
        let bold = t > 0.5;
        let title_alpha = if muted { 0.55 * fade } else { fade * dim };
        // Selected titles are large; pull back from pure white for less glare.
        let selected_rgb = theme::mix(theme::INK, theme::MUTED, 0.28);
        let base_rgb = theme::mix(theme::MUTED, selected_rgb, t);
        let title_color = theme::alpha(base_rgb, title_alpha * (0.85 + 0.15 * t));
        let title = text(title_string)
            .size(size)
            .color(title_color)
            .font(Font {
                weight: if bold { Weight::Bold } else { Weight::Normal },
                ..Font::DEFAULT
            })
            .width(Length::Fixed(wrap_w))
            .align_x(Alignment::Center)
            .wrapping(iced::widget::text::Wrapping::Word);
        let title: Element<'_, LauncherMessage> =
            container(title).width(Length::Fixed(wrap_w)).into();

        let sub_alpha = if muted { 0.55 * fade } else { fade * dim };
        let text_block = column![
            title,
            status_block(row, bold, muted, fade, sub_alpha, Some(wrap_w))
        ]
        .spacing(6)
        .width(Length::Fixed(wrap_w))
        .align_x(Alignment::Center);
        // Center the (possibly narrower) text under the art within the fixed slot.
        container(text_block)
            .width(Length::Fixed(max_art_w))
            .center_x(Length::Fixed(max_art_w))
            .into()
    } else {
        // Art only on stages too short for the text budget: zero-height (no
        // inter-block spacing); the slot box still carries the shared text
        // budget (see `slot_child_size_h`), so the art stays on the shared
        // centerline and the box bottom still meets the strip bottom.
        container(space())
            .width(Length::Fixed(max_art_w))
            .height(Length::Shrink)
            .into()
    };

    let art_cell = container(capsule)
        .width(Length::Fixed(art_w))
        .height(Length::Fixed(art_h));
    // Fixed-width cell so every slot shares the same horizontal centerline.
    let art = container(art_cell)
        .width(Length::Fixed(max_art_w))
        .center_x(Length::Fixed(max_art_w));

    // Art-only slots carry no text gap (their child box is art-only too);
    // text slots keep the art→text gap so neighbor titles sit one gap below
    // the art like the selected title does below the strip.
    let body_gap = if show_text { vstrip::H_TEXT_GAP } else { 0.0 };
    let body = column![art, label]
        .spacing(body_gap)
        .width(Length::Fixed(max_art_w))
        .height(Fill)
        .align_x(Alignment::Center);

    // Pad/keyboard navigate the strip — presentational slot (no mouse press/hover).
    container(body).width(Fill).height(Fill).into()
}

fn strip_capsule<'a>(
    row: &'a LauncherRow,
    selected: bool,
    muted: bool,
    hero_ready: bool,
    fade: f32,
    overlay: Option<(Element<'a, LauncherMessage>, f32)>,
) -> Element<'a, LauncherMessage> {
    // Subtle radius: image uses border_radius; card border matches for the ring.
    const HERO_RADIUS: f32 = 3.0;
    let fade = fade.clamp(0.0, 1.0);
    let art_fade = if muted { 0.55 * fade } else { fade };
    let art: Element<'_, LauncherMessage> = if row.skeleton {
        container(space()).width(Fill).height(Fill).into()
    } else {
        match row.hero_icon() {
            Some(icon) if hero_ready => iced::widget::image(icon.0)
                .width(Fill)
                .height(Fill)
                .content_fit(iced::ContentFit::Cover)
                .opacity(art_fade)
                .border_radius(HERO_RADIUS)
                .into(),
            Some(icon) => iced::widget::image(icon.0)
                .width(Fill)
                .height(Fill)
                .content_fit(iced::ContentFit::Cover)
                .opacity(0.55 * art_fade)
                .border_radius(HERO_RADIUS)
                .into(),
            None => container(
                text(row.title.chars().next().unwrap_or('?').to_string())
                    .size(if selected { 56.0 } else { 36.0 })
                    .color(if muted {
                        theme::alpha(theme::MUTED, 0.5 * fade)
                    } else {
                        theme::alpha(theme::MUTED, fade)
                    }),
            )
            .width(Fill)
            .height(Fill)
            .center_x(Fill)
            .center_y(Fill)
            .into(),
        }
    };

    let border = if selected {
        theme::alpha(theme::ACCENT, 0.85 * fade)
    } else {
        theme::alpha(theme::LINE, 0.45 * fade)
    };
    let border_w = if selected { 2.0 } else { 1.0 };
    // No fill: the slot fade rides on the art (see `art_fade`), so an
    // opaque card behind it would read as a grey plate fading in instead
    // of the art dissolving into the backdrop. The border already fades.
    let frame = move |_theme: &iced::Theme| iced::widget::container::Style {
        background: None,
        border: iced::Border {
            color: border,
            width: border_w,
            radius: HERO_RADIUS.into(),
        },
        ..iced::widget::container::Style::default()
    };

    if let Some((hints, overlay_alpha)) = overlay {
        let box_alpha = overlay_alpha.clamp(0.0, 1.0);
        let footer = container(hints)
            .width(Fill)
            .center_x(Fill)
            .padding(Padding {
                top: 10.0,
                right: 12.0,
                bottom: 10.0,
                left: 12.0,
            })
            .style(move |_theme: &iced::Theme| iced::widget::container::Style {
                background: Some(iced::Background::Color(theme::alpha(
                    iced::Color::BLACK,
                    0.82 * box_alpha,
                ))),
                border: iced::Border {
                    radius: iced::border::Radius {
                        top_left: 0.0,
                        top_right: 0.0,
                        bottom_right: HERO_RADIUS,
                        bottom_left: HERO_RADIUS,
                    },
                    ..Default::default()
                },
                ..iced::widget::container::Style::default()
            });
        let cues = column![space().height(Fill), footer,]
            .width(Fill)
            .height(Fill);
        if muted {
            // Edit mode, not in library: keep the full selection ring visible.
            let body = stack![container(art).width(Fill).height(Fill), cues,]
                .width(Fill)
                .height(Fill);
            container(body).width(Fill).height(Fill).style(frame).into()
        } else {
            // Play / in-library: footer covers the bottom accent edge.
            let framed_art = container(art).width(Fill).height(Fill).style(frame);
            stack![framed_art, cues].width(Fill).height(Fill).into()
        }
    } else {
        container(art).width(Fill).height(Fill).style(frame).into()
    }
}

#[cfg(test)]
mod tests {
    use super::chrome_flat;

    #[test]
    fn shell_veil_flattens_hint_presses() {
        // The Launcher's own veils already flatten; the shared shell enter/exit
        // veil comes from the App and must flatten too, or Float glyphs (the
        // pressed Circle hint included) paint above the exit scrim.
        assert!(!chrome_flat(0.0, 0.0, 0.0, 0.0));
        assert!(chrome_flat(0.0, 0.0, 0.0, 0.002));
        assert!(chrome_flat(0.002, 0.0, 0.0, 0.0));
        assert!(chrome_flat(0.0, 0.002, 0.0, 0.0));
        assert!(chrome_flat(0.0, 0.0, 0.002, 0.0));
    }
}
