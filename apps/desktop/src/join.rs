//! Keep the server identity shared by dialing, pins, passwords and bookmarks
//! in client-core's canonical form. Only the desktop form splits off the port.
use crate::workspace::{Connection, Workspace, set};
use gpui_kit::{App, Entity, Focusable, Window, component::input::InputState};
use pigeon_client::normalize_address;
use pigeon_protocol::{DEFAULT_PORT, wire::WSS_PATH};
use std::net::Ipv6Addr;

pub(crate) fn default_port(host: &str) -> u16 {
    if host.trim().starts_with("wss://") {
        443
    } else {
        DEFAULT_PORT
    }
}

fn inline_port(address: &str) -> bool {
    let raw = address.trim();
    let authority = raw.strip_prefix("wss://").map_or(raw, |s| {
        s.strip_suffix(WSS_PATH)
            .or_else(|| s.strip_suffix('/'))
            .unwrap_or(s)
    });
    authority
        .rsplit_once(':')
        .is_some_and(|(_, port)| !port.is_empty())
        && !authority.ends_with(']')
        && authority.parse::<Ipv6Addr>().is_err()
}

pub(crate) fn split_address(address: &str) -> (String, String) {
    let Ok(normalized) = normalize_address(address) else {
        return (address.to_owned(), String::new());
    };
    let (host, port) = normalized
        .rsplit_once(':')
        .expect("normalized address has a port");
    let custom = if port == default_port(host).to_string() {
        ""
    } else {
        port
    };
    (host.to_owned(), custom.to_owned())
}

fn resolve(address: &str, port: &str) -> Result<String, &'static str> {
    if address.trim().is_empty() {
        return Err(crate::i18n::tr("请填写服务器地址"));
    }
    let normalized = normalize_address(address)
        .map_err(|_| crate::i18n::tr("请输入有效的服务器地址，如 chat.example.com"))?;
    let port = port.trim();
    // A pasted endpoint wins even before the address field loses focus.
    if port.is_empty() || inline_port(address) {
        return Ok(normalized);
    }
    let port = port
        .parse::<u16>()
        .ok()
        .filter(|&p| p > 0 && port.bytes().all(|b| b.is_ascii_digit()))
        .ok_or_else(|| crate::i18n::tr("端口须为 1–65535"))?;
    let (host, _) = normalized
        .rsplit_once(':')
        .expect("normalized address has a port");
    Ok(format!("{host}:{port}"))
}

impl Workspace {
    pub(crate) fn join_address(&self, cx: &App) -> Result<String, &'static str> {
        resolve(
            &self.fields.address.read(cx).value(),
            &self.fields.port.read(cx).value(),
        )
    }

    pub(crate) fn set_join_address(&self, address: &str, window: &mut Window, cx: &mut App) {
        let (host, port) = split_address(address);
        set(&self.fields.address, &host, window, cx);
        set(&self.fields.port, &port, window, cx);
        self.refresh_port_hint(window, cx);
    }

    pub(crate) fn refresh_port_hint(&self, window: &mut Window, cx: &mut App) {
        let default = default_port(&self.fields.address.read(cx).value());
        self.fields.port.update(cx, |field, cx| {
            field.set_placeholder(default.to_string(), window, cx);
        });
    }

    pub(crate) fn finish_address(&self, window: &mut Window, cx: &mut App) {
        let address = self.fields.address.read(cx).value();
        if inline_port(&address)
            && let Ok(target) = normalize_address(&address)
        {
            self.set_join_address(&target, window, cx);
        }
    }

    pub(crate) fn clear_join_secrets(&self, window: &mut Window, cx: &mut App) {
        clear_secret(&self.fields.connect_password, window, cx);
        clear_secret(&self.fields.connect_invite, window, cx);
    }

    pub(crate) fn clear_preview_secrets(&self, window: &mut Window, cx: &mut App) {
        clear_secret(&self.fields.preview_password, window, cx);
        clear_secret(&self.fields.preview_invite, window, cx);
    }

    pub(crate) fn focus_join_form(&mut self, window: &mut Window, cx: &mut App) {
        self.open_connections();
        if self.snapshot.is_none()
            && !matches!(
                self.connection,
                Connection::Trust(_) | Connection::Changed { .. }
            )
        {
            self.fields.address.update(cx, |field, cx| {
                field.focus_handle(cx).focus(window, cx);
                field.select_all(window, cx);
            });
        }
    }
}

fn clear_secret(input: &Entity<InputState>, window: &mut Window, cx: &mut App) {
    input.update(cx, |field, cx| {
        field.set_value("", window, cx);
        field.set_masked(true, window, cx);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoints_round_trip_with_only_custom_ports_visible() {
        for (address, host, port, expected) in [
            (
                " Voice.Example ",
                "voice.example",
                "",
                "voice.example:32579",
            ),
            ("127.0.0.1:32579", "127.0.0.1", "", "127.0.0.1:32579"),
            ("[::1]:49000", "[::1]", "49000", "[::1]:49000"),
            ("2001:db8::1", "[2001:db8::1]", "", "[2001:db8::1]:32579"),
            ("wss://a.org/", "wss://a.org", "", "wss://a.org:443"),
            (
                "wss://a.org:32579/pigeonchat",
                "wss://a.org",
                "32579",
                "wss://a.org:32579",
            ),
            ("wss://[::1]:443", "wss://[::1]", "", "wss://[::1]:443"),
        ] {
            assert_eq!(split_address(address), (host.into(), port.into()));
            assert_eq!(resolve(host, port).unwrap(), expected);
            assert_eq!(resolve(address, " ").unwrap(), expected);
        }
    }

    #[test]
    fn pasted_ports_take_precedence_without_misreading_ipv6() {
        for (address, expected) in [
            ("[::1]", "[::1]:49321"),
            ("::1", "[::1]:49321"),
            ("wss://[::1]/pigeonchat", "wss://[::1]:49321"),
            ("wss://example.org:443/", "wss://example.org:443"),
            ("host:32579", "host:32579"),
            ("[::1]:65535", "[::1]:65535"),
        ] {
            assert_eq!(resolve(address, "49321").unwrap(), expected);
        }
        for port in ["0", "65536", "-1", "3.2", "+443", "a", "12 34"] {
            assert!(resolve("host", port).is_err());
        }
        for address in [
            "",
            "  ",
            "host:0",
            "host:bad",
            "https://bad",
            "wss://bad/path",
        ] {
            assert!(resolve(address, "").is_err());
        }
    }
}
