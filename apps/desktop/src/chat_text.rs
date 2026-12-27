//! Plain channel text. Only HTTP(S) links can leave the application.
//! No Markdown/HTML, remote previews or prefetching.
use crate::{
    mentions,
    view::{BLUE, BLUE_BG},
};
use gpui_kit::{
    base::{
        SelectableText, TextSelection, TextSelectionHandle, TextSelectionRegistration,
        TextSelectionRun,
    },
    *,
};
use pigeon_protocol::Snapshot;
use std::ops::Range;

pub(crate) fn tags<'a>(
    text: &'a str,
    state: &'a Snapshot,
) -> impl Iterator<Item = (Range<usize>, &'a str)> {
    let mut end = 0;
    text.match_indices(['@', '＠'])
        .filter_map(move |(i, sign)| {
            if i < end || !mentions::boundary(text, i) {
                return None;
            }
            let start = i + sign.len();
            let (id, len) = mentions::resolve(state, &text[start..])?;
            end = start + len;
            Some((i..end, id))
        })
}

fn web_url(raw: &str) -> Option<String> {
    if raw.contains(['\\', '\u{200b}', '\u{200e}', '\u{200f}', '\u{feff}'])
        || raw
            .chars()
            .any(|c| c.is_control() || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
    {
        return None;
    }
    let explicit = raw
        .get(..7)
        .is_some_and(|s| s.eq_ignore_ascii_case("http://"))
        || raw
            .get(..8)
            .is_some_and(|s| s.eq_ignore_ascii_case("https://"));
    let authority = if explicit {
        raw.split_once("://")?.1
    } else {
        raw
    }
    .split(['/', '?', '#'])
    .next()?;
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let parsed = if explicit {
        url::Url::parse(raw).ok()?
    } else {
        // Limit implicit links to common domains, excluding files, mail
        // addresses and custom URI schemes.
        let host = authority.split(':').next()?;
        let (base, tld) = host.rsplit_once('.')?;
        if base.is_empty()
            || base.starts_with('.')
            || host.contains("..")
            || !host
                .chars()
                .all(|c| c.is_alphanumeric() || ".-".contains(c))
        {
            return None;
        }
        let lower = tld.to_ascii_lowercase();
        const SUFFIXES: &[&str] = &[
            "com", "cn", "org", "gov", "net", "edu", "io", "me", "dev", "app", "gg", "co", "cc",
            "tv", "xyz", "info", "top", "ai", "tech", "de", "uk", "jp", "us", "中国",
        ];
        if !(base.contains('.') && host.to_ascii_lowercase().starts_with("www."))
            && !SUFFIXES.contains(&lower.as_str())
        {
            return None;
        }
        url::Url::parse(&format!("https://{raw}")).ok()?
    };
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return None;
    }
    Some(parsed.into())
}

fn separator(c: char) -> bool {
    c.is_whitespace() || "<>\"\x60“”‘’《》「」『』【】（），。；：！？、…".contains(c)
}

fn links(text: &str) -> Vec<(Range<usize>, String)> {
    if !text.contains('.') && !text.contains("://") {
        return vec![];
    }
    let mut links = vec![];
    let mut pos = 0;
    while pos < text.len() {
        let tail = &text[pos..];
        let Some(start) = tail.find(|c| !separator(c)) else {
            break;
        };
        pos += start;
        let token = text[pos..].split(separator).next().unwrap();
        pos += token.len();
        let mut candidate = token.trim_start_matches(['(', '[', '{', '\'']);
        // Chinese prose and parenthesized links often omit a leading space.
        if let Some(pos) = candidate.find("://") {
            let before = &candidate[..pos];
            if let Some(start) = [5usize, 4].into_iter().find_map(|len| {
                let start = pos.checked_sub(len)?;
                let scheme = before.get(start..)?;
                let prefix = before.get(..start)?;
                (matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https")
                    && prefix.ends_with(|c: char| !c.is_ascii() || "([{:=".contains(c))
                    && !prefix.contains(['@', ':', '/', '\\']))
                .then_some(start)
            }) {
                candidate = &candidate[start..];
            }
        }
        if !candidate.contains('.') && !candidate.contains("://") {
            continue;
        }
        let offset = pos - candidate.len();
        // Preserve URL-internal balanced parentheses, e.g. Wikipedia articles.
        let mut extra = [('(', ')'), ('[', ']'), ('{', '}')].map(|(open, close)| {
            (
                close,
                candidate
                    .matches(close)
                    .count()
                    .saturating_sub(candidate.matches(open).count()),
            )
        });
        let candidate = candidate.trim_end_matches(|c: char| {
            if ".,;:!?'".contains(c) {
                return true;
            }
            if let Some((_, n)) = extra.iter_mut().find(|(end, n)| *end == c && *n > 0) {
                *n -= 1;
                return true;
            }
            false
        });
        if let Some(url) = web_url(candidate) {
            links.push((offset..offset + candidate.len(), url));
        }
    }
    links
}

pub(crate) fn channel_text(text: &str, id: ElementId, state: &Snapshot) -> AnyElement {
    let links = links(text);
    let mut marks = vec![];
    for (range, who) in tags(text, state) {
        if links
            .iter()
            .any(|(r, _)| r.start < range.end && range.start < r.end)
        {
            continue;
        }
        let mine = who == state.me;
        marks.push((
            range,
            HighlightStyle {
                color: Some(rgb(if mine { 0x925808 } else { BLUE }).into()),
                background_color: Some(rgb(if mine { 0xffedbf } else { BLUE_BG }).into()),
                font_weight: Some(FontWeight::SEMIBOLD),
                ..Default::default()
            },
        ));
    }
    if links.is_empty() {
        return SelectableText::new(id, text.to_owned())
            .highlights(marks)
            .selection_color(rgba(0x235fce38).into())
            .into_any_element();
    }
    for (range, _) in &links {
        marks.push((
            range.clone(),
            HighlightStyle {
                color: Some(rgb(BLUE).into()),
                underline: Some(UnderlineStyle {
                    thickness: px(1.),
                    color: None,
                    wavy: false,
                }),
                ..Default::default()
            },
        ));
    }
    marks.sort_by_key(|(r, _)| r.start);
    LinkedText {
        id,
        text: text.to_owned().into(),
        marks,
        links,
    }
    .into_any_element()
}

// Share one layout for wrapping, pointer hit testing and plain-text selection.
#[derive(IntoElement)]
struct LinkedText {
    id: ElementId,
    text: SharedString,
    marks: Vec<(Range<usize>, HighlightStyle)>,
    links: Vec<(Range<usize>, String)>,
}

impl RenderOnce for LinkedText {
    fn render(self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        let text = self.text;
        let retained = w.use_keyed_state(self.id.clone(), cx, |w, cx| {
            let handle = TextSelectionHandle::new(text.to_string(), cx);
            let refresh = handle.refresh_window_on_change(w, cx);
            (handle, refresh)
        });
        let handle = retained.read(cx).0.clone();
        let styled = StyledText::new(text.clone()).with_highlights(self.marks);
        let layout = styled.layout().clone();
        let hit_layout = layout.clone();
        let register = handle.clone();
        let links = std::rc::Rc::new(self.links);
        let pointers = links.clone();
        let hover_layout = layout.clone();
        let hover_links = links.clone();
        let over_link = std::rc::Rc::new(std::cell::Cell::new(false));
        let painted = over_link.clone();
        let selection = canvas(
            move |bounds, w, cx| {
                let hitbox = w.insert_hitbox(bounds, HitboxBehavior::Normal);
                let registration = TextSelectionRegistration::new(hitbox.clone(), bounds)
                    .with_text_bounds(vec![bounds])
                    .with_rendered_element(&register, w, cx);
                register.register(registration, w, cx);
                hitbox
            },
            move |bounds, hitbox, w, cx| {
                let run = TextSelectionRun::new(text.clone(), layout.clone(), bounds);
                for r in handle.update_runs(&[run], cx).ranges().iter().flatten() {
                    if let (Some(from), Some(to)) = (
                        layout.position_for_index(r.start),
                        layout.position_for_index(r.end),
                    ) {
                        let height = layout.line_height();
                        let mut y = from.y;
                        while height > px(0.) && y <= to.y {
                            let a = if y == from.y { from.x } else { bounds.left() };
                            let b = if y + height > to.y {
                                to.x
                            } else {
                                bounds.right()
                            };
                            w.paint_quad(fill(
                                Bounds::from_corners(point(a, y), point(b, y + height)),
                                rgba(0x235fce38),
                            ));
                            y += height;
                        }
                    }
                }
                if let Ok(i) = layout.index_for_position(w.mouse_position())
                    && pointers.iter().any(|(r, _)| r.contains(&i))
                {
                    painted.set(true);
                    w.set_cursor_style(CursorStyle::PointingHand, &hitbox);
                }
            },
        )
        .absolute()
        .inset_0();
        div()
            .id(self.id)
            .relative()
            .min_w_0()
            .w_full()
            .child(selection)
            .child(styled)
            .on_mouse_move(move |e, w, _| {
                let over = hover_layout
                    .index_for_position(e.position)
                    .is_ok_and(|i| hover_links.iter().any(|(range, _)| range.contains(&i)));
                if over_link.replace(over) != over {
                    w.refresh()
                }
            })
            .on_click(move |event, w, cx| {
                let ClickEvent::Mouse(mouse) = event else {
                    return;
                };
                if mouse.down.button != MouseButton::Left
                    || mouse.down.click_count != 1
                    || mouse.down.modifiers.shift
                    || TextSelection::has_selection(w, cx)
                {
                    return;
                }
                let from = mouse.down.position;
                let to = mouse.up.position;
                if (from.x - to.x).abs() > px(3.) || (from.y - to.y).abs() > px(3.) {
                    return;
                }
                if let (Ok(a), Ok(b)) = (
                    hit_layout.index_for_position(from),
                    hit_layout.index_for_position(to),
                ) && let Some((_, dest)) = links
                    .iter()
                    .find(|(range, _)| range.contains(&a) && range.contains(&b))
                {
                    cx.stop_propagation();
                    cx.open_url(dest);
                }
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{links, tags};

    #[test]
    fn chat_features_urls_preserve_offsets_queries_punctuation_and_balanced_pairs() {
        let text = "一看https://example.org/词条_(A)?x=1&y=2#top，二（www.rust-lang.org）。\n[文档](https://example.org/docs) example.cn/go! HTTP://[::1]:9000";
        let result = links(text);
        assert_eq!(
            result
                .iter()
                .map(|(r, _)| &text[r.clone()])
                .collect::<Vec<_>>(),
            [
                "https://example.org/词条_(A)?x=1&y=2#top",
                "www.rust-lang.org",
                "https://example.org/docs",
                "example.cn/go",
                "HTTP://[::1]:9000"
            ]
        );
        assert_eq!(result[1].1, "https://www.rust-lang.org/");
        assert_eq!(result[4].1, "http://[::1]:9000/");
    }

    #[test]
    fn chat_features_only_web_targets_are_opened() {
        for input in [
            "hello@site.com",
            "file:///C:/foo.txt",
            "javascript:alert(1)",
            "ftp://site.com",
            "data:text/html,x",
            "pigeon://example.org",
            "https://",
            "https:///host",
            "https://safe.org@other.org/",
            "https://bad.com:99999",
            "https://a.com\\file",
            "https://good.com/\u{202e}file",
            "c:\\note.txt",
            "image.png",
            "192.168.1.1",
            "v0.3.0",
            "//server/path",
            "www.exe",
        ] {
            assert!(links(input).is_empty(), "{input:?}");
        }
    }

    #[test]
    fn chat_features_mentions_are_not_email_urls_or_longer_names() {
        let mut s = crate::ui_tests::snapshot();
        s.members[0].name = "云".into();
        s.members[1].name = "云雀".into();
        let text = "来@云雀，@云。 @云雀子 foo@云.com https://abc.org/?who=@云雀 @@云";
        let found = tags(text, &s)
            .map(|(r, id)| (&text[r], id))
            .collect::<Vec<_>>();
        assert_eq!(found, [("@云雀", "remote"), ("@云", "local")]);
        s.members[1].name = "云".into();
        assert_eq!(
            tags("@云#remote @云#local", &s)
                .map(|(_, id)| id)
                .collect::<Vec<_>>(),
            ["remote", "local"]
        );
        s.members[1].name = "云 飞".into();
        assert_eq!(tags("＠云 飞！", &s).next().unwrap().1, "remote");
    }
}
