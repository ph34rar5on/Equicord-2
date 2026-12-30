use std::time::{Duration, Instant};

use crate::api::settings_model;
use crate::components::gpui::platform;
use crate::plugin_api::notifications;

fn service_enabled(service: &str) -> bool {
    settings_model::get_or(&format!("plugins.OpenInApp.{service}"), true)
}

pub(crate) fn rewrite(url: &str) -> Option<String> {
    if !settings_model::get_or("plugins.OpenInApp.enabled", false) {
        return None;
    }
    let (service, target) = destination(url)?;
    service_enabled(service).then_some(target)
}

fn short_service(url: &str) -> Option<&'static str> {
    let service = match url.strip_prefix("https://")?.split_once('/')?.0 {
        "spotify.link" => "spotify",
        "s.team" => "steam",
        _ => return None,
    };
    https_parts(url)?;
    Some(service)
}

fn resolve(url: &str, mut redirect: impl FnMut(&str) -> Option<String>) -> Option<String> {
    let service = short_service(url)?;
    let mut current = url.to_owned();
    for _ in 0..5 {
        let next = redirect(&current)?;
        if let Some((owner, target)) = destination(&next) {
            return (owner == service).then_some(target);
        }
        if short_service(&next) != Some(service) || next == current || next == url {
            return None;
        }
        current = next;
    }
    None
}

pub(crate) fn open_short_link(url: &str) -> bool {
    let Some(service) = short_service(url) else {
        return false;
    };
    if !settings_model::get_or("plugins.OpenInApp.enabled", false)
        || !service_enabled(service)
        || !platform::ready()
        || !notifications::app_tasks_ready()
    {
        return false;
    }
    let url = url.to_owned();
    std::thread::Builder::new()
        .spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            let target = resolve(&url, |link| {
                let agent: ureq::Agent = ureq::Agent::config_builder()
                    .https_only(true)
                    .max_redirects(0)
                    .proxy(None)
                    .timeout_global(Some(deadline.checked_duration_since(Instant::now())?))
                    .build()
                    .into();
                let response = agent.head(link).call().ok()?;
                if !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
                    return None;
                }
                Some(response.headers().get("location")?.to_str().ok()?.to_owned())
            });
            notifications::run_on_app(move |app| {
                let link = target
                    .filter(|_| settings_model::get_or("plugins.OpenInApp.enabled", false) && service_enabled(service))
                    .unwrap_or(url);
                // SAFETY: the app task runs on the main thread with the live App.
                unsafe { platform::open_url(app, &link) };
            });
            notifications::wake();
        })
        .is_ok()
}

fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn https_parts(url: &str) -> Option<(&str, &str, &str)> {
    if url.len() > 8192
        || url
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '\\' | '"' | '<' | '>'))
    {
        return None;
    }
    let (host, rest) = url.strip_prefix("https://")?.split_once('/')?;
    let path = rest.split(['?', '#']).next()?.trim_end_matches('/');
    if path.is_empty() || path.split('/').any(|part| matches!(part, "" | "." | "..")) {
        return None;
    }
    Some((host, rest, path))
}

fn destination(url: &str) -> Option<(&'static str, String)> {
    let (host, rest, path) = https_parts(url)?;
    let segments = path.split('/').collect::<Vec<_>>();
    match host {
        "open.spotify.com" => {
            let (kind, id) = match segments.as_slice() {
                [kind, id] => (*kind, *id),
                [locale, kind, id] if locale.strip_prefix("intl-").is_some_and(language) => (*kind, *id),
                _ => return None,
            };
            if !matches!(
                kind,
                "track" | "album" | "artist" | "playlist" | "user" | "episode" | "prerelease"
            ) || !identifier(id)
            {
                return None;
            }
            Some(("spotify", format!("spotify://{kind}/{id}")))
        }
        "steamcommunity.com" | "help.steampowered.com" | "store.steampowered.com" => {
            Some(("steam", format!("steam://openurl/{url}")))
        }
        "store.epicgames.com" => Some(("epic", format!("com.epicgames.launcher://store/{rest}"))),
        "listen.tidal.com" | "tidal.com" => {
            let (kind, id) = path.strip_prefix("browse/").unwrap_or(path).split_once('/')?;
            if !matches!(
                kind,
                "track" | "album" | "artist" | "playlist" | "user" | "video" | "mix"
            ) || !identifier(id)
            {
                return None;
            }
            Some(("tidal", format!("tidal://{kind}/{id}")))
        }
        "music.apple.com" | "geo.music.apple.com" => {
            let parts = if language(segments[0]) {
                &segments[1..]
            } else {
                &segments
            };
            if !matches!(
                parts,
                ["album" | "artist" | "playlist" | "song" | "curator", _]
                    | ["album" | "artist" | "playlist" | "song" | "curator", _, _]
            ) {
                return None;
            }
            Some(("itunes", format!("itunes://music.apple.com/us/{}", parts.join("/"))))
        }
        "vrchat.com" => {
            let ["home", kind, id] = segments.as_slice() else {
                return None;
            };
            if !matches!(*kind, "user" | "avatar" | "world" | "group") || !identifier(id) {
                return None;
            }
            Some(("vrcx", format!("vrcx://{kind}/{id}")))
        }
        "t.me" if path == rest && path.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') => {
            Some(("telegram", format!("tg://resolve?domain={path}")))
        }
        _ => None,
    }
}

fn language(value: &str) -> bool {
    value.len() == 2 && value.bytes().all(|b| b.is_ascii_alphabetic())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_links_stop_at_the_matching_app_destination() {
        let mut visited = Vec::new();
        let target = resolve("https://spotify.link/first", |url| {
            visited.push(url.to_owned());
            match url {
                "https://spotify.link/first" => Some("https://spotify.link/second?src=share".into()),
                "https://spotify.link/second?src=share" => {
                    Some("https://open.spotify.com/intl-fr/album/abc?si=1".into())
                }
                _ => panic!("unexpected request to {url}"),
            }
        });
        assert_eq!(
            visited,
            ["https://spotify.link/first", "https://spotify.link/second?src=share"]
        );
        assert_eq!(target.as_deref(), Some("spotify://album/abc"));
        let steam = resolve("https://s.team/p/example", |_| {
            Some("https://store.steampowered.com/app/123/".into())
        });
        assert_eq!(
            steam.as_deref(),
            Some("steam://openurl/https://store.steampowered.com/app/123/")
        );
    }

    #[test]
    fn short_links_never_request_untrusted_or_cross_service_redirects() {
        for url in [
            "http://spotify.link/a",
            "https://spotify.link@other.example/a",
            "https://spotify.link.example/a",
            "https://spotify.link:443/a",
            "https://spotify.link/",
            "https://s.team/../a",
            "https://s.team/a\nb",
        ] {
            assert_eq!(resolve(url, |_| panic!("unexpected request")), None);
        }
        for next in [
            "https://s.team/other",
            "https://steamcommunity.com/profiles/123",
            "https://other.example/track/abc",
            "https://open.spotify.com/track/../abc",
            "spotify://track/abc",
            "https://spotify.link/first",
        ] {
            let mut count = 0;
            let target = resolve("https://spotify.link/first", |_| {
                count += 1;
                Some(next.into())
            });
            assert_eq!(target, None);
            assert_eq!(count, 1);
        }
    }

    #[test]
    fn short_links_fall_back_after_five_requests_or_an_error() {
        let mut count = 0;
        let target = resolve("https://s.team/0", |_| {
            count += 1;
            Some(format!("https://s.team/{count}"))
        });
        assert_eq!(target, None);
        assert_eq!(count, 5);
        assert_eq!(resolve("https://s.team/0", |_| None), None);
    }

    #[test]
    fn respects_plugin_and_service_switches() {
        let enabled = "plugins.OpenInApp.enabled";
        let spotify = "plugins.OpenInApp.spotify";
        let previous = [settings_model::value(enabled), settings_model::value(spotify)];
        let url = "https://open.spotify.com/track/abc";
        settings_model::set(enabled, false);
        assert_eq!(rewrite(url), None);
        settings_model::set(enabled, true);
        settings_model::set(spotify, false);
        assert_eq!(rewrite(url), None);
        assert_eq!(
            rewrite("https://t.me/example").as_deref(),
            Some("tg://resolve?domain=example")
        );
        settings_model::set(spotify, true);
        assert_eq!(rewrite(url).as_deref(), Some("spotify://track/abc"));
        for (key, value) in [enabled, spotify].into_iter().zip(previous) {
            settings_model::write_quiet(key, value);
        }
    }

    #[test]
    fn routes_supported_https_links_only() {
        for (url, expected) in [
            ("https://open.spotify.com/intl-de/album/abc?si=x", "spotify://album/abc"),
            ("https://open.spotify.com/user/abc", "spotify://user/abc"),
            (
                "https://steamcommunity.com/profiles/123",
                "steam://openurl/https://steamcommunity.com/profiles/123",
            ),
            (
                "https://store.epicgames.com/en-US/p/example",
                "com.epicgames.launcher://store/en-US/p/example",
            ),
            ("https://listen.tidal.com/browse/track/123", "tidal://track/123"),
            (
                "https://music.apple.com/gb/song/item/123?i=4",
                "itunes://music.apple.com/us/song/item/123",
            ),
            ("https://vrchat.com/home/world/wrld_123", "vrcx://world/wrld_123"),
            ("https://t.me/example_user", "tg://resolve?domain=example_user"),
        ] {
            assert_eq!(destination(url).unwrap().1, expected);
        }
        for url in [
            "https://open.spotify.com.invalid/album/abc",
            "https://open.spotify.com@invalid.example/album/abc",
            "https://t.me/abc?start=secret",
            "https://steamcommunity.com/abc\nmore",
            "https://vrchat.com/home/user/../../other",
            "https://music.apple.com/gb",
            "https://discord.com/oauth2/authorize",
            "http://t.me/test",
            "spotify://track/abc",
        ] {
            assert_eq!(destination(url), None);
        }
    }
}
