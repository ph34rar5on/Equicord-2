pub mod account_panel_server_profile;
pub mod advanced_permissions;
pub mod alt_krisp_switch;
pub mod always_animate;
pub mod always_expand_profiles;
pub mod always_expand_roles;
pub mod always_trust;
pub mod anonymise_file_names;
pub mod app_access;
pub mod at_someone;
pub(crate) mod authorize_page;
pub mod auto_zipper;
pub mod banners_everywhere;
pub mod better_activities;
#[cfg(all(windows, target_arch = "x86_64"))]
pub mod better_blocked_users;
#[cfg(all(windows, target_arch = "x86_64"))]
pub mod better_commands;
pub mod better_folders;
pub mod better_gif_picker;
pub mod better_mutual_servers;
pub mod better_plus_reacts;
pub mod better_poll_details;
pub mod better_role_dot;
pub mod better_search;
pub mod better_sessions;
pub mod better_upload_button;
pub mod better_youtube_embeds;
pub mod block_krisp;
pub mod blur_nsfw;
pub mod bypass_pin_prompt;
#[cfg(all(windows, target_arch = "x86_64"))]
pub mod channel_badges;
#[cfg(any(target_arch = "x86_64", all(target_arch = "aarch64", target_os = "macos")))]
pub mod channel_tabs;
#[cfg(all(windows, target_arch = "x86_64"))]
pub mod character_counter;
#[cfg(all(windows, target_arch = "x86_64"))]
pub mod clean_channel_name;
pub mod cleaner_channel_groups;
pub mod clickable_roles;
#[cfg(all(windows, target_arch = "x86_64"))]
pub mod clip_experiments;
#[cfg(all(windows, target_arch = "x86_64"))]
pub mod clips_enhancements;
pub mod color_sighted;
#[cfg(all(windows, target_arch = "x86_64"))]
pub mod content_warning;
#[cfg(all(windows, target_arch = "x86_64"))]
pub mod copy_file_contents;
#[cfg(all(windows, target_arch = "x86_64"))]
pub mod crash_handler;
#[cfg(windows)]
pub mod ctrl_q;
pub mod custom_folder_icons;
pub mod custom_idle;
pub mod custom_user_colors;
pub mod declared;
#[cfg(all(windows, target_arch = "x86_64"))]
pub mod declutter;
pub mod decor;
mod direct_file_download;
pub mod disable_call_idle;
pub mod drag_favorite_emotes;
pub mod edit_attachments;
pub mod fix_codeblock_gap;
#[cfg(all(windows, target_arch = "x86_64"))]
pub mod fix_spotify_embeds;
pub mod font_loader;
pub mod force_owner_crown;
pub mod full_vc_pfp;
pub mod gate;
pub mod gateway;
pub mod gif_paste;
#[cfg(any(test, target_os = "linux"))]
pub mod global_shortcuts;
#[cfg(all(windows, target_arch = "x86_64"))]
pub mod instant_screenshare;
#[cfg(windows)]
pub mod krisp;
#[cfg(any(target_os = "macos", test))]
pub mod krisp_macos;
pub(crate) mod leyline;
pub mod limitless_screenshare;
pub mod loading_quotes;
pub(crate) mod locate;
#[cfg(target_os = "macos")]
pub mod macos_appkit;
pub mod media_playback_speed;
pub mod message_alerts;
#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
pub mod messages;
pub mod mic_loopback_tester;
pub mod middle_click_tweaks;
pub mod native_audio;
pub mod never_pause_previews;
pub mod no_mosaic;
pub mod no_onboarding_delay;
pub mod no_pending_count;
pub mod no_role_headers;
pub mod no_rpc;
pub mod no_typing_animation;
pub mod no_unblock_to_jump;
pub mod normalize_message_links;
pub mod open_channel;
pub(crate) mod open_in_app;
pub mod permission_free_will;
pub mod picture_in_picture;
pub mod plain_folder_icon;
pub mod relaunch;
pub mod repatch;
#[cfg_attr(target_os = "linux", allow(dead_code))]
mod spotify_volume;
pub mod streaming_codec_disabler;
#[cfg(windows)]
pub mod text_gamma;
#[cfg(any(windows, target_os = "macos"))]
pub mod typing;
pub mod unlimited_accounts;
pub mod unlocked_avatar_zoom;
pub mod vc_double_click;
#[cfg(all(windows, target_arch = "x86_64"))]
pub mod vc_panel_settings;
pub mod volume_booster;
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub mod whitelisted_emojis;
