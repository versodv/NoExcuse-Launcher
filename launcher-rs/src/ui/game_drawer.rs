use crate::app::{LauncherApp, Message, QuickPreset};
use crate::core::scanner::GameEntry;
use crate::i18n::Strings;
use crate::icons;
use crate::theme::ResolvedTheme;
use crate::widgets::{ripple, slide_x, text};
use iced::widget::{
    button, checkbox, column, container, horizontal_space, image as iced_image, mouse_area, row,
    scrollable, stack, text_input, toggler, vertical_space,
};
use iced::{Alignment, Background, Border, Color, ContentFit, Element, Length, Shadow, Vector};

const OPTISCALER_SETUP: &str = if cfg!(windows) { "setup_windows.bat" } else { "setup_linux.sh" };

/// What the user has to set up outside the launcher before the installed mods work under Proton.
#[cfg(not(windows))]
fn view_launch_options<'a>(
    app: &'a LauncherApp,
    game: &'a GameEntry,
    rt: ResolvedTheme,
    s: &'static Strings,
) -> Option<Element<'a, Message>> {
    let options = crate::linux::launch::launch_options(game, &app.gpu_info);
    let needs_amd_proton = game.sr_installed || game.opti_sr_installed;
    if options.is_none() && !needs_amd_proton {
        return None;
    }
    let hint = |txt: &'static str| {
        text(txt)
            .size(11)
            .color(rt.text_muted)
            .wrapping(text::Wrapping::Word)
    };
    let mut title = row![
        icons::terminal(rt.warning),
        text(s.launch_opts_title).size(12).color(rt.warning),
        horizontal_space(),
    ]
    .spacing(7)
    .align_y(Alignment::Center);
    let mut col = column![].spacing(6);
    if let Some(options) = options {
        title = title.push(ripple(
            button(text(s.launch_opts_copy).size(11))
                .padding([4, 10])
                .style(move |_, st| rt.secondary_button(st))
                .on_press(Message::CopyLaunchOptions(options.clone())),
            8.0,
            rt.preset.is_light,
        ));
        let for_steam = options.ends_with("%command%");
        col = col
            .push(title)
            .push(text(options).size(11).color(rt.text_primary).wrapping(text::Wrapping::WordOrGlyph))
            .push(hint(if for_steam { s.launch_opts_steam } else { s.launch_opts_other }));
    } else {
        col = col.push(title);
    }
    if crate::linux::launch::fp8_disables_sr(game, &app.gpu_info) {
        col = col.push(hint(s.launch_opts_sr_fp8));
    }
    if needs_amd_proton {
        col = col.push(hint(s.launch_opts_sr_proton));
    }
    Some(
        container(col)
            .padding([8, 10])
            .width(Length::Fill)
            .style(move |_| container::Style {
                background: Some(Background::Color(Color { a: 0.12, ..rt.warning })),
                border: Border {
                    color: Color { a: 0.45, ..rt.warning },
                    width: 1.0,
                    radius: 8.0.into(),
                },
                ..Default::default()
            })
            .into(),
    )
}

/// Smoothly animated right slide-over Game Detail Drawer with dimmed backdrop.
/// Appears when clicking any game card in the clean Library; closes on Esc or backdrop click.
pub fn view_game_drawer<'a>(
    app: &'a LauncherApp,
    game: &'a GameEntry,
    rt: ResolvedTheme,
    s: &'static Strings,
    anim_t: f32, // 0.0 = closed, 1.0 = fully open
) -> Element<'a, Message> {
    let ease = 1.0 - (1.0 - anim_t.clamp(0.0, 1.0)).powi(4);
    let drawer_width = 456.0;
    // Rigid horizontal slide offset (0px when open, +456px off-screen when closed — ZERO squishing!)
    let offset_x = (1.0 - ease) * drawer_width;
    let backdrop_alpha = 0.80 * ease;

    let display_name = app.display_name_for(game);
    let is_fav = app.settings.game_override_bool(&game.id, "favorite");
    let is_hidden = app.settings.game_override_bool(&game.id, "hidden");
    let ac_confirmed = app.settings.game_override_bool(&game.id, "antiCheatConfirmed");
    let has_update = app.game_has_update(game);
    let job_busy = app.activity.active && app.activity.running;

    // Header: Rounded poster thumbnail + title + close button
    let thumb: Element<'a, Message> = if let Some(handle) = app.thumb_handles.get(&game.id) {
        iced_image(handle.clone())
            .width(72)
            .height(104)
            .content_fit(ContentFit::Fill)
            .into()
    } else {
        container(
            text(display_name.chars().next().unwrap_or('?').to_string())
                .size(26)
                .color(rt.text_muted),
        )
        .width(72)
        .height(102)
        .center_x(72)
        .center_y(102)
        .style(move |_| rt.elevated_card_style())
        .into()
    };

    let fg_status = if game.fg_installed {
        format!(
            "FG v{}{}",
            if game.fg_version.is_empty() { "?" } else { &game.fg_version },
            if app.game_fg_needs_update(game) {
                format!(" ({})", s.badge_update)
            } else {
                String::new()
            }
        )
    } else if game.opti_fg_installed {
        format!(
            "FG Opti v{}{}",
            if game.opti_fg_version.is_empty() { "?" } else { &game.opti_fg_version },
            if app.game_fg_needs_update(game) {
                format!(" ({})", s.badge_update)
            } else {
                String::new()
            }
        )
    } else {
        s.drawer_fg_off.into()
    };
    let sr_status = if game.sr_installed {
        format!(
            "SR v{} • {}{}",
            if game.sr_version.is_empty() { "?" } else { &game.sr_version },
            game.sr_config.mode,
            if app.game_sr_needs_update(game) {
                format!(" ({})", s.badge_update)
            } else {
                String::new()
            }
        )
    } else if game.opti_sr_installed {
        format!(
            "SR Opti v{}{}",
            if game.opti_sr_version.is_empty() { "?" } else { &game.opti_sr_version },
            if app.game_sr_needs_update(game) {
                format!(" ({})", s.badge_update)
            } else {
                String::new()
            }
        )
    } else {
        s.drawer_sr_off.into()
    };

    let pill = |txt: String, col: Color| {
        container(text(txt).size(11).color(col))
            .padding([3, 9])
            .style(move |_| container::Style {
                background: Some(Background::Color(Color { a: 0.14, ..col })),
                border: Border {
                    color: Color::TRANSPARENT,
                    width: 0.0,
                    radius: 999.0.into(),
                },
                ..Default::default()
            })
    };

    let mut top_meta_row = row![
        pill(game.source.clone(), rt.text_muted),
        pill(game.layout.to_ascii_uppercase(), rt.text_muted),
    ]
    .spacing(6)
    .align_y(Alignment::Center);

    if game.has_optiscaler {
        top_meta_row = top_meta_row.push(pill("OptiScaler".to_string(), rt.accent_secondary));
    }

    if game.fg_installed || game.sr_installed {
        let (abi_lbl, abi_col) = match game.abi_status.as_str() {
            "abi_v1" | "fg_v1_ready" | "sr_v1_standalone" => ("ABI v1", rt.success),
            "legacy_sr" => ("Legacy SR ABI", rt.warning),
            "legacy_fg" => ("Legacy FG ABI", rt.warning),
            _ => ("Legacy ABI", rt.warning),
        };
        top_meta_row = top_meta_row.push(pill(abi_lbl.to_string(), abi_col));
    }

    top_meta_row = top_meta_row.push(horizontal_space()).push(ripple(
        button(icons::win_close(rt.text_muted))
            .padding([6, 8])
            .style(move |_, st| rt.secondary_button(st))
            .on_press(Message::CloseGameDrawer),
        8.0,
        rt.preset.is_light,
    ));

    let header_meta = column![
        top_meta_row,
        text(display_name).size(20).color(rt.text_primary),
        row![
            pill(
                fg_status,
                if app.game_fg_needs_update(game) {
                    rt.warning
                } else if game.fg_installed || game.opti_fg_installed {
                    rt.accent
                } else {
                    rt.text_muted
                }
            ),
            pill(
                sr_status,
                if app.game_sr_needs_update(game) {
                    rt.warning
                } else if game.sr_installed || game.opti_sr_installed {
                    rt.accent_secondary
                } else {
                    rt.text_muted
                }
            ),
        ]
        .spacing(6),
    ]
    .spacing(8)
    .width(Length::Fill);

    let header = row![thumb, header_meta]
        .spacing(14)
        .align_y(Alignment::Start);

    let custom_exe_val = app
        .settings
        .game_override_str(&game.id, "customExe")
        .unwrap_or_default();
    let can_play = !custom_exe_val.is_empty()
        || !game.exe_path.is_empty()
        || (game.source.eq_ignore_ascii_case("Steam") && !game.steam_app_id.is_empty());

    // Primary Actions: Play, Open Folder, Favorite, Hide
    let mut play_btn_raw = button(
        row![icons::play(Color::WHITE), text(s.drawer_play).size(13)]
            .spacing(7)
            .align_y(Alignment::Center),
    )
    .padding([9, 18])
    .style(move |_, st| rt.primary_button(st));
    if can_play {
        play_btn_raw = play_btn_raw.on_press(Message::LaunchGame(game.id.clone()));
    }
    let play_btn = ripple(play_btn_raw, 10.0, false);

    let open_folder_btn = ripple(
        button(
            row![icons::folder_open(rt.text_primary), text(s.drawer_open_folder).size(12)]
                .spacing(6)
                .align_y(Alignment::Center),
        )
        .padding([9, 13])
        .style(move |_, st| rt.secondary_button(st))
        .on_press(Message::OpenGameFolder(game.id.clone())),
        10.0,
        rt.preset.is_light,
    );

    let fav_btn = ripple(
        button(
            row![
                icons::star(if is_fav { rt.warning } else { rt.text_muted }),
                text(s.drawer_favorite).size(12).color(if is_fav { rt.warning } else { rt.text_muted }),
            ]
            .spacing(5)
            .align_y(Alignment::Center),
        )
        .padding([9, 11])
        .style(move |_, st| rt.secondary_button(st))
        .on_press(Message::ToggleGameFavorite(game.id.clone())),
        10.0,
        rt.preset.is_light,
    );

    let hide_btn = ripple(
        button(
            text(if is_hidden { s.drawer_unhide } else { s.drawer_hide })
                .size(12)
                .color(rt.text_muted),
        )
        .padding([9, 11])
        .style(move |_, st| rt.secondary_button(st))
        .on_press(Message::ToggleGameHidden(game.id.clone())),
        10.0,
        rt.preset.is_light,
    );

    let actions_row = row![play_btn, open_folder_btn, fav_btn, hide_btn]
        .spacing(8)
        .align_y(Alignment::Center);

    // Anti-Cheat Warning Guard
    let mut sections = column![].spacing(14);

    // Optional rounded Hero banner when available (auto or custom hero)
    if let Some(hero_handle) = app.hero_handles.get(&game.id) {
        sections = sections.push(
            iced_image(hero_handle.clone())
                .width(Length::Fill)
                .height(Length::Fixed(128.0))
                .content_fit(ContentFit::Fill),
        );
    }

    sections = sections.push(header).push(actions_row);

    if let Some((ok, ref msg)) = app.drawer_status_msg {
        let tint = if ok { rt.success } else { rt.danger };
        sections = sections.push(
            container(
                row![
                    if ok {
                        icons::check(tint)
                    } else {
                        icons::shield(tint)
                    },
                    text(msg.as_str())
                        .size(12)
                        .color(rt.text_primary)
                        .wrapping(text::Wrapping::Word),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            )
            .padding([9, 12])
            .width(Length::Fill)
            .style(move |_| container::Style {
                background: Some(Background::Color(Color { a: 0.15, ..tint })),
                border: Border {
                    color: Color { a: 0.48, ..tint },
                    width: 1.0,
                    radius: 10.0.into(),
                },
                ..Default::default()
            }),
        );
    }

    if !game.mod_integrity_issues.is_empty() {
        let can_repair = !job_busy && (!game.anti_cheat_detected || ac_confirmed);
        let mut repair_btn_raw = button(
            row![
                icons::reset(rt.text_primary),
                text(s.drawer_integrity_repair)
                    .size(12)
                    .color(rt.text_primary),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .padding([7, 13])
        .style(move |_, st| rt.secondary_button(st));
        if can_repair {
            repair_btn_raw = repair_btn_raw.on_press(Message::RepairGameMods(game.id.clone()));
        }

        let mut issue_col = column![
            row![
                icons::shield(rt.warning),
                text(s.drawer_integrity_title).size(12).color(rt.warning),
            ]
            .spacing(7)
            .align_y(Alignment::Center),
        ]
        .spacing(6);
        for iss in &game.mod_integrity_issues {
            issue_col = issue_col.push(
                text(format!("• {iss}"))
                    .size(11)
                    .color(rt.text_muted)
                    .wrapping(text::Wrapping::Word),
            );
        }
        issue_col = issue_col.push(ripple(repair_btn_raw, 8.0, rt.preset.is_light));

        sections = sections.push(
            container(issue_col)
                .padding(12)
                .width(Length::Fill)
                .style(move |_| container::Style {
                    background: Some(Background::Color(Color { a: 0.14, ..rt.warning })),
                    border: Border {
                        color: Color { a: 0.55, ..rt.warning },
                        width: 1.0,
                        radius: 10.0.into(),
                    },
                    ..Default::default()
                }),
        );
    }

    if app.gpu_info.vendor_id != 0 && app.gpu_info.vendor_id != 0x1002 {
        sections = sections.push(
            container(
                column![
                    row![
                        icons::shield(rt.warning),
                        text(s.drawer_non_amd_warn_title).size(12).color(rt.warning),
                    ]
                    .spacing(7)
                    .align_y(Alignment::Center),
                    text(s.drawer_non_amd_warn)
                        .size(11)
                        .color(rt.text_muted)
                        .wrapping(text::Wrapping::Word),
                ]
                .spacing(5),
            )
            .padding(12)
            .width(Length::Fill)
            .style(move |_| container::Style {
                background: Some(Background::Color(Color { a: 0.12, ..rt.warning })),
                border: Border {
                    color: Color { a: 0.45, ..rt.warning },
                    width: 1.0,
                    radius: 10.0.into(),
                },
                ..Default::default()
            }),
        );
    }

    if game.anti_cheat_detected {
        let vendors = game.anti_cheat_vendors.join(", ");
        let ac_box = container(
            column![
                row![
                    icons::shield(rt.warning),
                    text(format!("Anti-Cheat: {vendors}"))
                        .size(13)
                        .color(rt.warning),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
                text(s.drawer_ac_warning).size(12).color(rt.text_muted),
                checkbox(s.drawer_ac_confirm, ac_confirmed)
                    .on_toggle({
                        let id = game.id.clone();
                        move |v| Message::ToggleAntiCheatConfirm(id.clone(), v)
                    })
                    .size(16)
                    .text_size(12),
            ]
            .spacing(8),
        )
        .padding(14)
        .width(Length::Fill)
        .style(move |_| container::Style {
            background: Some(Background::Color(Color { a: 0.14, ..rt.warning })),
            border: Border {
                color: Color { a: 0.55, ..rt.warning },
                width: 1.0,
                radius: 10.0.into(),
            },
            ..Default::default()
        });
        sections = sections.push(ac_box);
    }

    // Mod Management Section (FG + SR selection & Install/Update + Uninstall)
    let opti_mode = game.has_optiscaler && (game.optiscaler_managed || app.drawer_optiscaler_mode);
    let confirmed_dir = app.settings.game_override_str(&game.id, "confirmedDllDir");
    let target_confirmed = game.is_target_confirmed(confirmed_dir.as_deref());
    let can_auto_install = game.can_auto_install(opti_mode, confirmed_dir.as_deref());
    let can_install = !job_busy
        && can_auto_install
        && (app.drawer_want_fg || app.drawer_want_sr)
        && (!game.anti_cheat_detected || ac_confirmed);

    // Mod Management: Install/Update uses clean frosted glass (accent reserved ONLY for Play & selected modes)
    let mut install_btn_raw = button(
        row![
            icons::download(rt.text_primary),
            text(if has_update {
                s.drawer_update_selected
            } else {
                s.drawer_install_update
            })
            .size(13)
            .color(rt.text_primary),
        ]
        .spacing(7)
        .align_y(Alignment::Center),
    )
    .padding([9, 16])
    .style(move |_, st| rt.secondary_button(st));
    if can_install {
        install_btn_raw = install_btn_raw.on_press(Message::InstallSelectedForGame(game.id.clone()));
    }

    let can_uninstall = !job_busy
        && if opti_mode {
            (app.drawer_want_fg && game.opti_fg_installed)
                || (app.drawer_want_sr && game.opti_sr_installed)
        } else {
            (app.drawer_want_fg && game.fg_installed) || (app.drawer_want_sr && game.sr_installed)
        };
    let mut uninstall_btn_raw = button(
        row![icons::trash(rt.danger), text(s.drawer_uninstall).size(12).color(rt.danger)]
            .spacing(6)
            .align_y(Alignment::Center),
    )
    .padding([9, 13])
    .style(move |_, st| rt.secondary_button(st));
    if can_uninstall {
        uninstall_btn_raw =
            uninstall_btn_raw.on_press(Message::UninstallSelectedForGame(game.id.clone()));
    }

    let mut mod_col = column![
        text(s.drawer_mods_section).size(14).color(rt.text_primary),
    ]
    .spacing(10);

    if game.optiscaler_status == "v10_uninstalled" || game.optiscaler_status == "legacy_v09" {
        let warn_txt = if game.optiscaler_status == "v10_uninstalled" {
            s.drawer_opti_uninstalled_warn.replace("setup_windows.bat", OPTISCALER_SETUP)
        } else {
            s.drawer_opti_v09_warn.to_string()
        };
        let warn_title = if game.optiscaler_status == "v10_uninstalled" {
            "OptiScaler Setup Incomplete (OptiScaler.dll)"
        } else {
            "Legacy OptiScaler v0.9.x Detected"
        };
        sections = sections.push(
            container(
                column![
                    row![
                        icons::shield(rt.warning),
                        text(warn_title).size(12).color(rt.warning),
                    ]
                    .spacing(7)
                    .align_y(Alignment::Center),
                    text(warn_txt)
                        .size(11)
                        .color(rt.text_muted)
                        .wrapping(text::Wrapping::Word),
                ]
                .spacing(6),
            )
            .padding(12)
            .width(Length::Fill)
            .style(move |_| container::Style {
                background: Some(Background::Color(Color { a: 0.14, ..rt.warning })),
                border: Border {
                    color: Color { a: 0.50, ..rt.warning },
                    width: 1.0,
                    radius: 10.0.into(),
                },
                ..Default::default()
            }),
        );
    }

    let can_bootstrap_opti = game.can_bootstrap_optiscaler(confirmed_dir.as_deref());
    if game.layout == "manual_unready" || (game.layout == "dlssg_only" && !can_bootstrap_opti) {
        let (warn_title, warn_txt) = if game.layout == "dlssg_only" {
            (s.drawer_dlssg_only_title, s.drawer_dlssg_only_warn)
        } else {
            (s.drawer_manual_unready_title, s.drawer_manual_unready_warn)
        };
        sections = sections.push(
            container(
                column![
                    row![
                        icons::shield(rt.warning),
                        text(warn_title).size(12).color(rt.warning),
                    ]
                    .spacing(7)
                    .align_y(Alignment::Center),
                    text(warn_txt)
                        .size(11)
                        .color(rt.text_muted)
                        .wrapping(text::Wrapping::Word),
                ]
                .spacing(6),
            )
            .padding(12)
            .width(Length::Fill)
            .style(move |_| container::Style {
                background: Some(Background::Color(Color { a: 0.14, ..rt.warning })),
                border: Border {
                    color: Color { a: 0.50, ..rt.warning },
                    width: 1.0,
                    radius: 10.0.into(),
                },
                ..Default::default()
            }),
        );
    }

    let installable_cands: Vec<_> = game
        .candidate_dll_dirs
        .iter()
        .filter(|c| c.kind_rank >= 2)
        .collect();
    if game.dll_dir_ambiguous || installable_cands.len() > 1 {
        let needs_confirm = !target_confirmed;
        let tint = if needs_confirm { rt.warning } else { rt.accent };
        let mut picker_col = column![
            row![
                icons::shield(tint),
                text(if needs_confirm {
                    s.drawer_ambiguous_title
                } else {
                    s.drawer_candidates_title
                })
                .size(12)
                .color(tint),
            ]
            .spacing(7)
            .align_y(Alignment::Center),
            text(if needs_confirm {
                s.drawer_ambiguous_warn
            } else {
                s.drawer_candidates_hint
            })
            .size(11)
            .color(rt.text_muted)
            .wrapping(text::Wrapping::Word),
        ]
        .spacing(6);

        let root_prefix = format!(
            "{}{}",
            game.root_dir.trim_end_matches(['\\', '/']),
            std::path::MAIN_SEPARATOR
        );
        for cand in &installable_cands {
            let is_selected = cand.path.eq_ignore_ascii_case(&game.dll_dir) && target_confirmed;
            let rel = if cand
                .path
                .to_ascii_lowercase()
                .starts_with(&root_prefix.to_ascii_lowercase())
            {
                &cand.path[root_prefix.len()..]
            } else if cand.path.eq_ignore_ascii_case(&game.root_dir) {
                "."
            } else {
                cand.path.as_str()
            };
            let short_layout = match cand.layout.as_str() {
                "modular" => "FSR 3.1",
                "monolithic" => "MONO",
                "loader" => "LOADER",
                "optiscaler" => "OPTI",
                _ => "DLL",
            };
            let tag = if cand.has_real_exe {
                format!("{short_layout} • EXE")
            } else {
                short_layout.to_string()
            };
            let gid = game.id.clone();
            let cpath = cand.path.clone();
            let btn = button(
                row![
                    text(rel)
                        .size(11)
                        .color(if is_selected { Color::WHITE } else { rt.text_primary })
                        .width(Length::Fill)
                        .wrapping(text::Wrapping::Word),
                    text(tag)
                        .size(10)
                        .color(if is_selected { Color::WHITE } else { rt.text_muted })
                        .wrapping(text::Wrapping::None),
                ]
                .spacing(10)
                .align_y(Alignment::Center),
            )
            .padding([7, 10])
            .width(Length::Fill)
            .style(move |_, st| {
                if is_selected {
                    rt.primary_button(st)
                } else {
                    rt.secondary_button(st)
                }
            })
            .on_press(Message::ConfirmGameDllDir(gid, cpath));

            picker_col = picker_col.push(ripple(btn, 8.0, rt.preset.is_light));
        }

        sections = sections.push(
            container(picker_col)
                .padding(12)
                .width(Length::Fill)
                .style(move |_| {
                    let mut st = rt.drawer_inner_card_style();
                    if needs_confirm {
                        st.border.color = Color { a: 0.55, ..rt.warning };
                    }
                    st
                }),
        );
    }

    if game.has_optiscaler && !game.optiscaler_managed {
        let can_standalone = matches!(game.layout.as_str(), "modular" | "monolithic" | "loader");
        let mut std_btn = button(text("Standalone").size(11))
            .padding([5, 10])
            .style(move |_, st| {
                if !opti_mode {
                    rt.primary_button(st)
                } else {
                    rt.secondary_button(st)
                }
            });
        if can_standalone {
            std_btn = std_btn.on_press(Message::DrawerSetOptiScalerMode(false));
        }
        let opti_btn = button(text("OptiScaler Plugin").size(11))
            .padding([5, 10])
            .style(move |_, st| {
                if opti_mode {
                    rt.primary_button(st)
                } else {
                    rt.secondary_button(st)
                }
            })
            .on_press(Message::DrawerSetOptiScalerMode(true));

        mod_col = mod_col.push(
            row![
                text("Install Target").size(12).color(rt.text_muted),
                horizontal_space(),
                ripple(std_btn, 8.0, rt.preset.is_light),
                ripple(opti_btn, 8.0, rt.preset.is_light),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        );
        if opti_mode {
            mod_col = mod_col.push(
                text("Installs into OptiScaler\\custom\\NoExcuse-FG (ffx_fg + dlssg) and NoExcuse-SR (ffx), auto-bootstraps official FSR cores/shaders, and sets default providers in OptiScaler.ini.")
                    .size(11)
                    .color(rt.text_muted)
                    .wrapping(text::Wrapping::Word),
            );
        } else {
            mod_col = mod_col.push(
                container(
                    text(s.drawer_opti_standalone_conflict_warn)
                        .size(11)
                        .color(rt.warning)
                        .wrapping(text::Wrapping::Word),
                )
                .padding([8, 10])
                .width(Length::Fill)
                .style(move |_| container::Style {
                    background: Some(Background::Color(Color { a: 0.12, ..rt.warning })),
                    border: Border {
                        color: Color { a: 0.45, ..rt.warning },
                        width: 1.0,
                        radius: 8.0.into(),
                    },
                    ..Default::default()
                }),
            );
        }
    }

    if !opti_mode && game.layout == "monolithic" && app.drawer_want_fg {
        let zt_btn = button(text(s.drawer_fg_inj_zerotouch).size(11))
            .padding([5, 10])
            .style(move |_, st| {
                if !app.drawer_legacy_monolithic {
                    rt.primary_button(st)
                } else {
                    rt.secondary_button(st)
                }
            })
            .on_press(Message::DrawerSetLegacyMonolithic(false));
        let leg_btn = button(text(s.drawer_fg_inj_direct).size(11))
            .padding([5, 10])
            .style(move |_, st| {
                if app.drawer_legacy_monolithic {
                    rt.primary_button(st)
                } else {
                    rt.secondary_button(st)
                }
            })
            .on_press(Message::DrawerSetLegacyMonolithic(true));

        mod_col = mod_col
            .push(
                row![
                    text(s.drawer_fg_injection_label).size(12).color(rt.text_muted),
                    horizontal_space(),
                    ripple(zt_btn, 8.0, rt.preset.is_light),
                    ripple(leg_btn, 8.0, rt.preset.is_light),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .push(
                text(s.drawer_fg_inj_direct_hint)
                    .size(11)
                    .color(rt.text_muted)
                    .wrapping(text::Wrapping::Word),
            );
    }

    mod_col = mod_col
        .push(
            row![
                checkbox("NoExcuse-FG (Auto / 2×–6×)", app.drawer_want_fg)
                    .on_toggle(Message::DrawerToggleWantFg)
                    .size(16)
                    .text_size(12),
                horizontal_space(),
                text(if app.rel_fg.latest_tag.is_empty() {
                    "—".into()
                } else {
                    app.rel_fg.latest_tag.clone()
                })
                .size(11)
                .color(rt.text_muted),
            ]
            .align_y(Alignment::Center),
        )
        .push(
            row![
                checkbox("NoExcuse-SR (FSR4+ / FSR4−)", app.drawer_want_sr)
                    .on_toggle(Message::DrawerToggleWantSr)
                    .size(16)
                    .text_size(12),
                horizontal_space(),
                text(if app.rel_sr.latest_tag.is_empty() {
                    "—".into()
                } else {
                    app.rel_sr.latest_tag.clone()
                })
                .size(11)
                .color(rt.text_muted),
            ]
            .align_y(Alignment::Center),
        );

    if app.gpu_info.is_rdna4 && app.drawer_want_sr {
        mod_col = mod_col.push(
            container(
                column![
                    row![
                        icons::shield(rt.warning),
                        text(s.drawer_rdna4_sr_warn_title)
                            .size(11)
                            .color(rt.warning),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center),
                    text(s.drawer_rdna4_sr_warn)
                        .size(11)
                        .color(rt.text_muted)
                        .wrapping(text::Wrapping::Word),
                ]
                .spacing(4),
            )
            .padding([8, 10])
            .width(Length::Fill)
            .style(move |_| container::Style {
                background: Some(Background::Color(Color { a: 0.12, ..rt.warning })),
                border: Border {
                    color: Color { a: 0.48, ..rt.warning },
                    width: 1.0,
                    radius: 8.0.into(),
                },
                ..Default::default()
            }),
        );
    }

    if !game.has_optiscaler && can_bootstrap_opti {
        let can_boot = !job_busy
            && (app.drawer_want_fg || app.drawer_want_sr)
            && (!game.anti_cheat_detected || ac_confirmed);
        let mut boot_btn = button(
            row![
                icons::download(rt.text_primary),
                text(s.drawer_opti_bootstrap_btn)
                    .size(13)
                    .color(rt.text_primary),
            ]
            .spacing(7)
            .align_y(Alignment::Center),
        )
        .padding([9, 16])
        .style(move |_, st| rt.secondary_button(st));
        if can_boot {
            boot_btn =
                boot_btn.on_press(Message::BootstrapOptiScalerAndInstall(game.id.clone()));
        }

        let inputs_str = if game.upscaler_inputs.is_empty() {
            String::new()
        } else {
            format!(
                "{}: {}",
                s.drawer_opti_inputs_label,
                game.upscaler_inputs.join(" • ")
            )
        };
        let mut info_col = column![
            text(s.drawer_opti_bootstrap_desc)
                .size(11)
                .color(rt.text_muted)
                .wrapping(text::Wrapping::Word),
        ]
        .spacing(4);
        if !inputs_str.is_empty() {
            info_col = info_col.push(text(inputs_str).size(11).color(rt.accent));
        }

        mod_col = mod_col
            .push(info_col)
            .push(ripple(boot_btn, 10.0, rt.preset.is_light));
    } else {
        let mut btn_row = row![
            ripple(install_btn_raw, 10.0, rt.preset.is_light),
            ripple(uninstall_btn_raw, 10.0, rt.preset.is_light),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        if game.can_optional_optiscaler(confirmed_dir.as_deref()) {
            let can_opt = !job_busy
                && (app.drawer_want_fg || app.drawer_want_sr)
                && (!game.anti_cheat_detected || ac_confirmed);
            let mut opt_btn = button(
                row![
                    icons::download(rt.text_muted),
                    text("OptiScaler v10")
                        .size(11)
                        .color(rt.text_muted),
                ]
                .spacing(5)
                .align_y(Alignment::Center),
            )
            .padding([9, 11])
            .style(move |_, st| rt.secondary_button(st));
            if can_opt {
                opt_btn =
                    opt_btn.on_press(Message::BootstrapOptiScalerAndInstall(game.id.clone()));
            }
            btn_row = btn_row
                .push(horizontal_space())
                .push(ripple(opt_btn, 10.0, rt.preset.is_light));
        }

        mod_col = mod_col.push(btn_row);
    }

    if game.has_optiscaler && game.optiscaler_managed {
        let mut rm_opti_btn = button(
            row![
                icons::trash(rt.danger),
                text(s.drawer_opti_remove_btn).size(12).color(rt.danger),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .padding([7, 12])
        .style(move |_, st| rt.secondary_button(st));
        if !job_busy {
            rm_opti_btn =
                rm_opti_btn.on_press(Message::UninstallOptiScalerBootstrap(game.id.clone()));
        }
        let proxy_note = if game.optiscaler_proxy_dll.is_empty() {
            String::new()
        } else {
            format!(" ({})", game.optiscaler_proxy_dll)
        };
        mod_col = mod_col.push(
            row![
                ripple(rm_opti_btn, 8.0, rt.preset.is_light),
                text(format!("{}{proxy_note}", s.drawer_opti_managed_badge))
                    .size(11)
                    .color(rt.text_muted),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        );
    }

    let standalone = game.fg_installed || game.sr_installed;
    if standalone || game.opti_fg_installed || game.opti_sr_installed {
        // As OptiScaler plugins, the mods hide their own menu and add a tab to OptiScaler's.
        let mut hint = if standalone { s.drawer_hotkeys_hint } else { s.drawer_hotkeys_hint_opti }.to_string();
        if standalone && game.has_optiscaler {
            hint.push_str("  •  [Insert] OptiScaler");
        }
        mod_col = mod_col.push(
            container(
                text(hint)
                    .size(11)
                    .color(rt.text_muted)
                    .wrapping(text::Wrapping::Word),
            )
            .padding([6, 10])
            .width(Length::Fill)
            .style(move |_| container::Style {
                background: Some(Background::Color(Color {
                    a: 0.08,
                    ..rt.accent
                })),
                border: Border {
                    color: Color {
                        a: 0.25,
                        ..rt.accent
                    },
                    width: 1.0,
                    radius: 8.0.into(),
                },
                ..Default::default()
            }),
        );
    }

    #[cfg(not(windows))]
    if let Some(card) = view_launch_options(app, game, rt, s) {
        mod_col = mod_col.push(card);
    }

    let mod_card = container(mod_col)
        .padding(16)
        .width(Length::Fill)
        .style(move |_| rt.drawer_inner_card_style());

    sections = sections.push(mod_card);

    // Quick FG / SR Settings (Progressive disclosure: basic controls visible, advanced collapsible!)
    if let (Some(fg_cfg), Some(sr_cfg)) = (&app.drawer_fg_edit, &app.drawer_sr_edit) {
        let mode_pill = |label: &'static str, active: bool, msg: Message| {
            ripple(
                button(text(label).size(11))
                    .padding([5, 9])
                    .style(move |_, st| {
                        if active {
                            rt.primary_button(st)
                        } else {
                            rt.secondary_button(st)
                        }
                    })
                    .on_press(msg),
                8.0,
                rt.preset.is_light,
            )
        };

        let t_row = |lbl: &'static str, val: bool, on_t: fn(bool) -> Message| {
            row![
                text(lbl).size(12).color(rt.text_primary),
                horizontal_space(),
                toggler(val).on_toggle(on_t).size(18),
            ]
            .align_y(Alignment::Center)
        };

        let step_btn = |lbl: &'static str, msg: Message| {
            ripple(
                button(text(lbl).size(11).color(rt.text_primary))
                    .padding([5, 9])
                    .style(move |_, st| rt.secondary_button(st))
                    .on_press(msg),
                8.0,
                rt.preset.is_light,
            )
        };

        let fg_modes = row![
            mode_pill("Auto", fg_cfg.mode.eq_ignore_ascii_case("DFG"), Message::DrawerSetFgMode("DFG".into())),
            mode_pill("2×", fg_cfg.mode == "2x", Message::DrawerSetFgMode("2x".into())),
            mode_pill("3×", fg_cfg.mode == "3x", Message::DrawerSetFgMode("3x".into())),
            mode_pill("4×", fg_cfg.mode == "4x", Message::DrawerSetFgMode("4x".into())),
            mode_pill("5×", fg_cfg.mode == "5x", Message::DrawerSetFgMode("5x".into())),
            mode_pill("6×", fg_cfg.mode == "6x", Message::DrawerSetFgMode("6x".into())),
        ]
        .spacing(5);

        let sr_modes = row![
            mode_pill("FSR4+", sr_cfg.mode == "FSR4+", Message::DrawerSetSrMode("FSR4+".into())),
            mode_pill("FSR4−", sr_cfg.mode == "FSR4-", Message::DrawerSetSrMode("FSR4-".into())),
            mode_pill("FSR4− Lite", sr_cfg.mode == "FSR4- Lite", Message::DrawerSetSrMode("FSR4- Lite".into())),
        ]
        .spacing(6);

        let preset_row = column![
            text(s.drawer_presets_label).size(11).color(rt.text_muted),
            row![
                ripple(
                    button(text(s.preset_balanced).size(11).color(rt.text_primary))
                        .padding([5, 10])
                        .style(move |_, st| rt.secondary_button(st))
                        .on_press(Message::ApplyQuickPreset(QuickPreset::Balanced)),
                    8.0,
                    rt.preset.is_light,
                ),
                ripple(
                    button(text(s.preset_low_latency).size(11).color(rt.text_primary))
                        .padding([5, 10])
                        .style(move |_, st| rt.secondary_button(st))
                        .on_press(Message::ApplyQuickPreset(QuickPreset::LowLatency)),
                    8.0,
                    rt.preset.is_light,
                ),
                ripple(
                    button(text(s.preset_max_smooth).size(11).color(rt.text_primary))
                        .padding([5, 10])
                        .style(move |_, st| rt.secondary_button(st))
                        .on_press(Message::ApplyQuickPreset(QuickPreset::MaxSmooth)),
                    8.0,
                    rt.preset.is_light,
                ),
            ]
            .spacing(6),
        ]
        .spacing(5);

        let mut cfg_col = column![
            text(s.drawer_quick_settings).size(14).color(rt.text_primary),
            preset_row,
            column![
                text("Frame Gen Mode").size(11).color(rt.text_muted),
                fg_modes,
            ]
            .spacing(5),
        ]
        .spacing(10);

        if fg_cfg.mode.eq_ignore_ascii_case("DFG") {
            let scaling_row = row![
                text(s.drawer_dfg_scaling_label).size(12).color(rt.text_muted),
                horizontal_space(),
                mode_pill(
                    s.drawer_dfg_adaptive_opt,
                    fg_cfg.dfg_adaptive,
                    Message::DrawerSetDfgAdaptive(true)
                ),
                mode_pill(
                    s.drawer_dfg_step_opt,
                    !fg_cfg.dfg_adaptive,
                    Message::DrawerSetDfgAdaptive(false)
                ),
            ]
            .spacing(6)
            .align_y(Alignment::Center);
            cfg_col = cfg_col.push(scaling_row);

            cfg_col = cfg_col.push(t_row("Auto Target (VRR)", fg_cfg.dfg_auto, Message::DrawerSetDfgAuto));
            if !fg_cfg.dfg_auto {
                let dfg_fps_row = row![
                    text("Target FPS").size(12).color(rt.text_muted),
                    horizontal_space(),
                    step_btn("-10", Message::DrawerSetDfgTarget(fg_cfg.dfg_target - 10)),
                    text_input("180", &app.drawer_dfg_target_text)
                        .on_input(Message::DrawerSetDfgTargetText)
                        .padding([5, 8])
                        .size(12)
                        .width(Length::Fixed(62.0))
                        .style(move |_, st| rt.text_input_style(st)),
                    step_btn("+10", Message::DrawerSetDfgTarget(fg_cfg.dfg_target + 10)),
                ]
                .spacing(6)
                .align_y(Alignment::Center);
                cfg_col = cfg_col.push(dfg_fps_row);
            }
        }

        let qc_block = column![
            text(s.drawer_queuecut_label).size(11).color(rt.text_muted),
            row![
                mode_pill("Off", fg_cfg.queue_cut.eq_ignore_ascii_case("Off"), Message::DrawerSetQueueCut("Off".into())),
                mode_pill("Auto", fg_cfg.queue_cut.eq_ignore_ascii_case("Auto"), Message::DrawerSetQueueCut("Auto".into())),
                mode_pill("Conservative", fg_cfg.queue_cut.eq_ignore_ascii_case("Conservative"), Message::DrawerSetQueueCut("Conservative".into())),
                mode_pill("Aggressive", fg_cfg.queue_cut.eq_ignore_ascii_case("Aggressive"), Message::DrawerSetQueueCut("Aggressive".into())),
            ]
            .spacing(5),
            text(s.drawer_queuecut_hint)
                .size(10)
                .color(rt.text_muted)
                .wrapping(text::Wrapping::Word),
        ]
        .spacing(5);
        cfg_col = cfg_col.push(qc_block);

        let base_fps_row = row![
            text(s.drawer_base_fps_label).size(12).color(rt.text_muted),
            horizontal_space(),
            step_btn("-10", Message::DrawerSetTargetBaseFps(fg_cfg.target_base_fps - 10)),
            text_input("0", &app.drawer_target_base_fps_text)
                .on_input(Message::DrawerSetTargetBaseFpsText)
                .padding([5, 8])
                .size(12)
                .width(Length::Fixed(62.0))
                .style(move |_, st| rt.text_input_style(st)),
            step_btn("+10", Message::DrawerSetTargetBaseFps(fg_cfg.target_base_fps + 10)),
        ]
        .spacing(6)
        .align_y(Alignment::Center);
        cfg_col = cfg_col.push(base_fps_row);

        cfg_col = cfg_col.push(
            column![
                text("Super Resolution Mode").size(11).color(rt.text_muted),
                sr_modes,
            ]
            .spacing(5),
        );

        let menu_key_row = column![
            text(s.drawer_menu_key_label).size(11).color(rt.text_muted),
            row![
                mode_pill("Home", fg_cfg.menu_key.eq_ignore_ascii_case("Home"), Message::DrawerSetMenuKey("Home".into())),
                mode_pill("Insert", fg_cfg.menu_key.eq_ignore_ascii_case("Insert"), Message::DrawerSetMenuKey("Insert".into())),
                mode_pill("End", fg_cfg.menu_key.eq_ignore_ascii_case("End"), Message::DrawerSetMenuKey("End".into())),
                mode_pill("F9", fg_cfg.menu_key.eq_ignore_ascii_case("F9"), Message::DrawerSetMenuKey("F9".into())),
                mode_pill("F10", fg_cfg.menu_key.eq_ignore_ascii_case("F10"), Message::DrawerSetMenuKey("F10".into())),
                mode_pill("F11", fg_cfg.menu_key.eq_ignore_ascii_case("F11"), Message::DrawerSetMenuKey("F11".into())),
            ]
            .spacing(5),
        ]
        .spacing(5);

        let fps_key_row = column![
            text(s.drawer_fps_key_label).size(11).color(rt.text_muted),
            row![
                mode_pill("PageUp", fg_cfg.fps_counter_key.eq_ignore_ascii_case("PageUp"), Message::DrawerSetFpsCounterKey("PageUp".into())),
                mode_pill("PageDown", fg_cfg.fps_counter_key.eq_ignore_ascii_case("PageDown"), Message::DrawerSetFpsCounterKey("PageDown".into())),
                mode_pill("F8", fg_cfg.fps_counter_key.eq_ignore_ascii_case("F8"), Message::DrawerSetFpsCounterKey("F8".into())),
                mode_pill("F12", fg_cfg.fps_counter_key.eq_ignore_ascii_case("F12"), Message::DrawerSetFpsCounterKey("F12".into())),
                mode_pill("Off", fg_cfg.fps_counter_key.eq_ignore_ascii_case("Off"), Message::DrawerSetFpsCounterKey("Off".into())),
            ]
            .spacing(5),
        ]
        .spacing(5);

        cfg_col = cfg_col.push(menu_key_row).push(fps_key_row);

        // Collapsible Advanced .ini controls (crisp SVG chevrons, no missing Unicode glyphs)
        let adv_toggle = ripple(
            button(
                row![
                    text(s.drawer_advanced_settings).size(12).color(rt.text_muted),
                    horizontal_space(),
                    if app.drawer_show_advanced {
                        icons::chevron_up(rt.text_muted)
                    } else {
                        icons::chevron_down(rt.text_muted)
                    },
                ]
                .align_y(Alignment::Center)
                .width(Length::Fill),
            )
            .width(Length::Fill)
            .padding([8, 12])
            .style(move |_, st| rt.secondary_button(st))
            .on_press(Message::DrawerToggleAdvanced),
            8.0,
            rt.preset.is_light,
        );
        cfg_col = cfg_col.push(adv_toggle);

        if app.drawer_show_advanced {
            let vrr_row = row![
                text("VRR Cap").size(12).color(rt.text_muted).width(Length::Fixed(104.0)),
                mode_pill("Auto", fg_cfg.vrr_mode == 1, Message::DrawerSetVrrMode(1)),
                mode_pill("Manual", fg_cfg.vrr_mode == 0, Message::DrawerSetVrrMode(0)),
                mode_pill("Off", fg_cfg.vrr_mode == 2, Message::DrawerSetVrrMode(2)),
            ]
            .spacing(6)
            .align_y(Alignment::Center);

            cfg_col = cfg_col.push(vrr_row);

            if fg_cfg.vrr_mode == 0 {
                let manual_hz_row = row![
                    text("Manual VRR Hz").size(12).color(rt.text_muted),
                    horizontal_space(),
                    step_btn("-10", Message::DrawerSetManualHz(fg_cfg.manual_hz - 10)),
                    text_input("144", &app.drawer_manual_hz_text)
                        .on_input(Message::DrawerSetManualHzText)
                        .padding([5, 8])
                        .size(12)
                        .width(Length::Fixed(62.0))
                        .style(move |_, st| rt.text_input_style(st)),
                    step_btn("+10", Message::DrawerSetManualHz(fg_cfg.manual_hz + 10)),
                ]
                .spacing(6)
                .align_y(Alignment::Center);
                cfg_col = cfg_col.push(manual_hz_row);
            }

            let sharp_display = if sr_cfg.sharpness == "0.00" {
                "Off"
            } else {
                sr_cfg.sharpness.as_str()
            };
            let sharp_block = column![
                text(format!("RCAS Sharpness  •  {sharp_display}"))
                    .size(11)
                    .color(rt.text_muted),
                row![
                    mode_pill("Auto", sr_cfg.sharpness == "Auto", Message::DrawerSetSrSharpness("Auto".into())),
                    mode_pill("Off", sr_cfg.sharpness == "0.00", Message::DrawerSetSrSharpness("0.00".into())),
                    mode_pill("0.20", sr_cfg.sharpness == "0.20", Message::DrawerSetSrSharpness("0.20".into())),
                    mode_pill("0.30", sr_cfg.sharpness == "0.30", Message::DrawerSetSrSharpness("0.30".into())),
                    mode_pill("0.40", sr_cfg.sharpness == "0.40", Message::DrawerSetSrSharpness("0.40".into())),
                ]
                .spacing(5),
                row![
                    mode_pill("0.50", sr_cfg.sharpness == "0.50", Message::DrawerSetSrSharpness("0.50".into())),
                    mode_pill("0.60", sr_cfg.sharpness == "0.60", Message::DrawerSetSrSharpness("0.60".into())),
                    mode_pill("0.70", sr_cfg.sharpness == "0.70", Message::DrawerSetSrSharpness("0.70".into())),
                    mode_pill("0.80", sr_cfg.sharpness == "0.80", Message::DrawerSetSrSharpness("0.80".into())),
                    mode_pill("1.00", sr_cfg.sharpness == "1.00", Message::DrawerSetSrSharpness("1.00".into())),
                ]
                .spacing(5),
            ]
            .spacing(5);

            let hudless_row = row![
                text("HUD-less").size(12).color(rt.text_muted).width(Length::Fixed(104.0)),
                mode_pill("Auto", fg_cfg.disable_hudless == 0, Message::DrawerSetDisableHudless(0)),
                mode_pill("Disable", fg_cfg.disable_hudless == 1, Message::DrawerSetDisableHudless(1)),
                mode_pill("Keep", fg_cfg.disable_hudless == 2, Message::DrawerSetDisableHudless(2)),
            ]
            .spacing(5)
            .align_y(Alignment::Center);

            let neural_row = row![
                text("NeuralScale").size(12).color(rt.text_muted).width(Length::Fixed(104.0)),
                mode_pill("Auto", fg_cfg.neural_scale == 0, Message::DrawerSetNeuralScale(0)),
                mode_pill("100%", fg_cfg.neural_scale == 100, Message::DrawerSetNeuralScale(100)),
                mode_pill("75%", fg_cfg.neural_scale == 75, Message::DrawerSetNeuralScale(75)),
                mode_pill("50%", fg_cfg.neural_scale == 50, Message::DrawerSetNeuralScale(50)),
            ]
            .spacing(5)
            .align_y(Alignment::Center);

            let rdna2_row = row![
                text("RDNA2Int8").size(12).color(rt.text_muted).width(Length::Fixed(104.0)),
                mode_pill("FP16", fg_cfg.rdna2_int8 == 0, Message::DrawerSetRdna2Int8(0)),
                mode_pill("Quality", fg_cfg.rdna2_int8 == 1, Message::DrawerSetRdna2Int8(1)),
                mode_pill("Balanced", fg_cfg.rdna2_int8 == 2, Message::DrawerSetRdna2Int8(2)),
                mode_pill("Fast", fg_cfg.rdna2_int8 == 3, Message::DrawerSetRdna2Int8(3)),
            ]
            .spacing(5)
            .align_y(Alignment::Center);

            let theme_block = column![
                text("Overlay Theme").size(11).color(rt.text_muted),
                row![
                    mode_pill("Vice", fg_cfg.theme.eq_ignore_ascii_case("vice"), Message::DrawerSetOverlayTheme("vice".into())),
                    mode_pill("Fluent", fg_cfg.theme.eq_ignore_ascii_case("fluent"), Message::DrawerSetOverlayTheme("fluent".into())),
                    mode_pill("Tactical", fg_cfg.theme.eq_ignore_ascii_case("tactical"), Message::DrawerSetOverlayTheme("tactical".into())),
                    mode_pill("Minimal", fg_cfg.theme.eq_ignore_ascii_case("minimal"), Message::DrawerSetOverlayTheme("minimal".into())),
                ]
                .spacing(5),
                row![
                    mode_pill("Compact", fg_cfg.theme.eq_ignore_ascii_case("compact"), Message::DrawerSetOverlayTheme("compact".into())),
                    mode_pill("Classic", fg_cfg.theme.eq_ignore_ascii_case("classic"), Message::DrawerSetOverlayTheme("classic".into())),
                    mode_pill("Crimson", fg_cfg.theme.eq_ignore_ascii_case("crimson"), Message::DrawerSetOverlayTheme("crimson".into())),
                    mode_pill("Light", fg_cfg.theme.eq_ignore_ascii_case("light"), Message::DrawerSetOverlayTheme("light".into())),
                ]
                .spacing(5),
                row![
                    mode_pill("Aurora", fg_cfg.theme.eq_ignore_ascii_case("aurora"), Message::DrawerSetOverlayTheme("aurora".into())),
                    mode_pill("Emerald", fg_cfg.theme.eq_ignore_ascii_case("emerald"), Message::DrawerSetOverlayTheme("emerald".into())),
                    mode_pill("Amber", fg_cfg.theme.eq_ignore_ascii_case("amber"), Message::DrawerSetOverlayTheme("amber".into())),
                    mode_pill("Sakura", fg_cfg.theme.eq_ignore_ascii_case("sakura"), Message::DrawerSetOverlayTheme("sakura".into())),
                ]
                .spacing(5),
            ]
            .spacing(5);

            cfg_col = cfg_col
                .push(sharp_block)
                .push(hudless_row)
                .push(neural_row)
                .push(rdna2_row)
                .push(t_row("Telemetry HUD", fg_cfg.telemetry, Message::DrawerSetTelemetry))
                .push(t_row("FPS Counter (PageUp)", fg_cfg.fps_counter, Message::DrawerSetFpsCounter))
                .push(t_row("Depth-Aware MFG", fg_cfg.depth_aware, Message::DrawerSetDepthAware))
                .push(t_row("Halo / Head Guard (FgGuard)", fg_cfg.fg_guard, Message::DrawerSetFgGuard))
                .push(t_row("Anti-Ghost MFG", fg_cfg.anti_ghost_mfg, Message::DrawerSetAntiGhost))
                .push(t_row("HUD Fix", fg_cfg.hud_fix, Message::DrawerSetHudFix))
                .push(t_row(s.drawer_upgrade_fsr31_label, fg_cfg.upgrade_fsr31, Message::DrawerSetUpgradeFsr31))
                .push(t_row("High-Priority Present Queue", fg_cfg.high_prio_present_queue, Message::DrawerSetHighPrioQueue))
                .push(t_row("Tear-Free Present", fg_cfg.tear_free, Message::DrawerSetTearFree))
                .push(t_row("Block Input in Menu", fg_cfg.block_input, Message::DrawerSetBlockInput))
                .push(theme_block);
        }

        let mut save_btn_raw = button(
            text(if app.drawer_saving {
                s.drawer_saving
            } else {
                s.drawer_save_settings
            })
            .size(12)
            .color(rt.text_primary),
        )
        .padding([8, 16])
        .style(move |_, st| rt.secondary_button(st));
        if !app.drawer_saving {
            save_btn_raw = save_btn_raw.on_press(Message::SaveDrawerConfigs(game.id.clone()));
        }

        let mut apply_all_btn = button(
            text(s.drawer_apply_all)
                .size(11)
                .color(rt.text_muted),
        )
        .padding([7, 11])
        .style(move |_, st| rt.secondary_button(st));
        if !app.drawer_saving {
            apply_all_btn = apply_all_btn.on_press(Message::ApplyDrawerToAllInstalled);
        }

        let defaults_btn = button(
            text(s.drawer_save_defaults)
                .size(11)
                .color(rt.text_muted),
        )
        .padding([7, 11])
        .style(move |_, st| rt.secondary_button(st))
        .on_press(Message::SaveDrawerAsDefaults);

        let save_row = column![
            row![
                ripple(save_btn_raw, 10.0, rt.preset.is_light),
                ripple(defaults_btn, 10.0, rt.preset.is_light),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            ripple(apply_all_btn, 10.0, rt.preset.is_light),
        ]
        .spacing(8);

        cfg_col = cfg_col.push(save_row);

        sections = sections.push(
            container(cfg_col)
                .padding(16)
                .width(Length::Fill)
                .style(move |_| rt.drawer_inner_card_style()),
        );
    }

    // Collapsible Game Customization & Artwork Section (Rename, Custom Cover/Hero, Reset Art, Custom EXE & Launch Args)

    let mut custom_col = column![
        ripple(
            button(
                row![
                    icons::edit(rt.text_muted),
                    text(s.drawer_customize_section).size(13).color(rt.text_primary),
                    horizontal_space(),
                    if app.drawer_show_customize {
                        icons::chevron_up(rt.text_muted)
                    } else {
                        icons::chevron_down(rt.text_muted)
                    },
                ]
                .spacing(8)
                .align_y(Alignment::Center)
                .width(Length::Fill),
            )
            .width(Length::Fill)
            .padding([8, 12])
            .style(move |_, st| rt.secondary_button(st))
            .on_press(Message::DrawerToggleCustomize),
            8.0,
            rt.preset.is_light,
        ),
    ]
    .spacing(10);

    if app.drawer_show_customize {
        let rename_input = text_input(s.drawer_rename_placeholder, &app.drawer_name_edit)
            .on_input(Message::DrawerNameChanged)
            .on_submit(Message::SaveDrawerCustomization(game.id.clone()))
            .padding([8, 11])
            .size(12)
            .style(move |_, st| rt.text_input_style(st));

        let art_row = row![
            ripple(
                button(
                    row![icons::image_icon(rt.text_primary), text(s.drawer_pick_cover).size(12)]
                        .spacing(6)
                        .align_y(Alignment::Center),
                )
                .padding([7, 11])
                .style(move |_, st| rt.secondary_button(st))
                .on_press(Message::PickGameCover(game.id.clone())),
                8.0,
                rt.preset.is_light,
            ),
            ripple(
                button(
                    row![icons::image_icon(rt.text_primary), text(s.drawer_pick_hero).size(12)]
                        .spacing(6)
                        .align_y(Alignment::Center),
                )
                .padding([7, 11])
                .style(move |_, st| rt.secondary_button(st))
                .on_press(Message::PickGameHero(game.id.clone())),
                8.0,
                rt.preset.is_light,
            ),
            ripple(
                button(
                    row![icons::reset(rt.text_muted), text(s.drawer_reset_art).size(12).color(rt.text_muted)]
                        .spacing(5)
                        .align_y(Alignment::Center),
                )
                .padding([7, 10])
                .style(move |_, st| rt.secondary_button(st))
                .on_press(Message::ResetGameArt(game.id.clone())),
                8.0,
                rt.preset.is_light,
            ),
        ]
        .spacing(7)
        .align_y(Alignment::Center);

        let mut exe_row = row![
            ripple(
                button(
                    row![icons::terminal(rt.text_primary), text(s.drawer_pick_exe).size(12)]
                        .spacing(6)
                        .align_y(Alignment::Center),
                )
                .padding([7, 11])
                .style(move |_, st| rt.secondary_button(st))
                .on_press(Message::PickGameCustomExe(game.id.clone())),
                8.0,
                rt.preset.is_light,
            ),
        ]
        .spacing(7)
        .align_y(Alignment::Center);

        if !custom_exe_val.is_empty() {
            exe_row = exe_row.push(ripple(
                button(text(s.drawer_clear).size(12).color(rt.danger))
                    .padding([7, 10])
                    .style(move |_, st| rt.secondary_button(st))
                    .on_press(Message::ClearGameCustomExe(game.id.clone())),
                8.0,
                rt.preset.is_light,
            ));
        }

        let exe_display = if custom_exe_val.is_empty() {
            if game.exe_path.is_empty() {
                "—".to_string()
            } else {
                game.exe_path.clone()
            }
        } else {
            custom_exe_val
        };

        let args_input = text_input(s.drawer_launch_args_placeholder, &app.drawer_args_edit)
            .on_input(Message::DrawerArgsChanged)
            .on_submit(Message::SaveDrawerCustomization(game.id.clone()))
            .padding([8, 11])
            .size(12)
            .style(move |_, st| rt.text_input_style(st));

        custom_col = custom_col
            .push(
                column![
                    text(s.drawer_rename_label).size(11).color(rt.text_muted),
                    rename_input,
                ]
                .spacing(4),
            )
            .push(art_row)
            .push(
                column![
                    text(s.drawer_custom_exe_label).size(11).color(rt.text_muted),
                    text(exe_display).size(11).color(rt.text_muted),
                    exe_row,
                ]
                .spacing(4),
            )
            .push(
                column![
                    text(s.drawer_launch_args_label).size(11).color(rt.text_muted),
                    args_input,
                ]
                .spacing(4),
            )
            .push(
                row![
                    ripple(
                        button(text(s.drawer_save_custom).size(12).color(rt.text_primary))
                            .padding([8, 14])
                            .style(move |_, st| rt.secondary_button(st))
                            .on_press(Message::SaveDrawerCustomization(game.id.clone())),
                        8.0,
                        rt.preset.is_light,
                    ),
                ]
                .align_y(Alignment::Center),
            )
            .push({
                let mut diag_btn = button(
                    row![
                        icons::archive(rt.text_muted),
                        text(s.drawer_game_diag_zip).size(12).color(rt.text_muted),
                    ]
                    .spacing(7)
                    .align_y(Alignment::Center),
                )
                .width(Length::Fill)
                .padding([8, 12])
                .style(move |_, st| rt.secondary_button(st));
                if !app.system_busy {
                    diag_btn = diag_btn.on_press(Message::CreateSupportBundle(Some(game.id.clone())));
                }
                ripple(diag_btn, 8.0, rt.preset.is_light)
            });
    }

    sections = sections.push(
        container(custom_col)
            .padding(16)
            .width(Length::Fill)
            .style(move |_| rt.drawer_inner_card_style()),
    );

    // Subtle path info at bottom
    sections = sections.push(
        container(
            column![
                text(s.drawer_dll_dir).size(10).color(rt.text_muted),
                text(game.dll_dir.as_str()).size(11).color(rt.text_muted),
            ]
            .spacing(3),
        )
        .padding([8, 10])
        .width(Length::Fill),
    );

    // 100% opaque theme-matched frosted glass drawer (NO vertical border line, pure soft shadow)
    // Rigidly translated via `slide_x` so content never squishes or reflows during open/close!
    let drawer_body = scrollable(
        sections
            .padding(iced::Padding {
                top: 44.0,
                right: 22.0,
                bottom: 28.0,
                left: 22.0,
            })
            .width(Length::Fill),
    )
    .style(move |_, st| rt.scrollable_style(st))
    .width(Length::Fill)
    .height(Length::Fill);

    let drawer_panel = slide_x(
        container(drawer_body)
            .width(Length::Fixed(drawer_width))
            .height(Length::Fill)
            .style(move |_| container::Style {
                background: Some(rt.drawer_background()),
                border: Border::default(),
                shadow: Shadow {
                    color: Color::from_rgba(0.0, 0.0, 0.0, 0.72),
                    offset: Vector::new(-16.0, 0.0),
                    blur_radius: 46.0,
                },
                ..Default::default()
            }),
        offset_x,
    );

    let scrim_color = Color {
        r: rt.bg_1.r * 0.25,
        g: rt.bg_1.g * 0.25,
        b: rt.bg_1.b * 0.25,
        a: backdrop_alpha,
    };

    let backdrop = mouse_area(
        container(vertical_space())
            .width(Length::Fill)
            .height(Length::Fill)
            .style(move |_| container::Style {
                background: Some(Background::Color(scrim_color)),
                ..Default::default()
            }),
    )
    .on_press(Message::CloseGameDrawer);

    stack![
        backdrop,
        container(drawer_panel)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::End),
    ]
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}
