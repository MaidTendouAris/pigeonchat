//! No HTML, remote previews or prefetching. Only validated HTTP(S) links leave the app.
use crate::appearance::{ColorRole, rgb};
use crate::{mentions, view::BLUE};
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

#[derive(Debug, PartialEq)]
enum Block<'a> {
    Text(&'a str),
    Code(&'a str),
}
fn blocks(mut raw: &str) -> Vec<Block<'_>> {
    let mut out = Vec::new();
    while let Some((left, after)) = raw.split_once("```") {
        let Some((code, tail)) = after.split_once("```") else {
            break;
        };
        let code = match code.split_once('\n') {
            Some((lang, body))
                if lang.len() <= 20
                    && lang
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "-_+#".contains(c)) =>
            {
                body
            }
            _ => code,
        };
        if !left.trim().is_empty() {
            out.push(Block::Text(left.trim_end_matches('\n')));
        }
        out.push(Block::Code(code.strip_suffix('\n').unwrap_or(code)));
        raw = tail.strip_prefix('\n').unwrap_or(tail);
    }
    if !raw.is_empty() {
        out.push(Block::Text(raw));
    }
    out
}

#[derive(Default)]
struct Inline {
    text: String,
    bold: Vec<Range<usize>>,
    code: Vec<Range<usize>>,
    hidden: bool,
}
fn inline(mut raw: &str, reveal: bool) -> Inline {
    let mut out = Inline::default();
    while let Some(pos) = raw.find(['*', '`', '|']) {
        out.text.push_str(&raw[..pos]);
        raw = &raw[pos..];
        let delim = if raw.starts_with("**") {
            "**"
        } else if raw.starts_with("||") {
            "||"
        } else {
            "`"
        };
        if let Some(after) = raw.strip_prefix(delim)
            && let Some((inside, rest)) = after.split_once(delim)
            && !inside.is_empty()
        {
            let start = out.text.len();
            match delim {
                "||" => {
                    out.hidden = true;
                    out.text.push_str(if reveal { inside } else { "[••••]" });
                }
                "**" => {
                    out.text.push_str(inside);
                    out.bold.push(start..out.text.len());
                }
                _ => {
                    out.text.push_str(inside);
                    out.code.push(start..out.text.len());
                }
            }
            raw = rest;
        } else {
            out.text.push_str(&raw[..1]);
            raw = &raw[1..];
        }
    }
    out.text.push_str(raw);
    out
}

#[derive(IntoElement)]
struct Spoiler {
    id: ElementId,
    hidden: AnyElement,
    shown: AnyElement,
}
impl RenderOnce for Spoiler {
    fn render(self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        use gpui_kit::component::{
            Sizable,
            button::{Button, ButtonVariants},
        };
        let flag = w.use_keyed_state(self.id.clone(), cx, |_, _| false);
        let visible = *flag.read(cx);
        crate::view::column()
            .gap_1()
            .child(if visible {
                crate::motion::fade_in(
                    crate::view::column().min_w_0().child(self.shown),
                    ElementId::NamedChild(self.id.clone().into(), "reveal".into()),
                )
                .into_any_element()
            } else {
                self.hidden
            })
            .child(
                crate::view::row().child(
                    Button::new(self.id)
                        .ghost()
                        .small()
                        .label(if visible {
                            crate::i18n::tr("隐藏剧透")
                        } else {
                            crate::i18n::tr("显示剧透")
                        })
                        .on_click(move |_, w, cx| {
                            flag.update(cx, |v, _| *v = !*v);
                            w.refresh();
                        }),
                ),
            )
    }
}
pub(crate) fn accessible(text: &str) -> String {
    if text.contains("||") {
        inline(text, false).text
    } else {
        text.to_owned()
    }
}
fn paragraph(text: &str, id: ElementId, state: &Snapshot) -> AnyElement {
    let parsed = inline(text, false);
    if !parsed.hidden {
        return rich_text(parsed, id, state);
    }
    Spoiler {
        id: SharedString::from(format!("spoiler-{id:?}")).into(),
        hidden: rich_text(parsed, id.clone(), state),
        shown: rich_text(inline(text, true), id, state),
    }
    .into_any_element()
}
pub(crate) fn channel_text(text: &str, id: ElementId, state: &Snapshot) -> AnyElement {
    use gpui_kit::component::{
        Sizable,
        button::{Button, ButtonVariants},
    };
    if !text.contains("```") {
        return paragraph(text, id, state);
    }
    crate::view::column()
        .gap_1()
        .min_w_0()
        .children(blocks(text).into_iter().enumerate().map(|(idx, block)| {
            let key = SharedString::from(format!("block-{id:?}-{idx}"));
            match block {
                Block::Text(t) => paragraph(t, key.into(), state),
                Block::Code(code) => {
                    let copy = code.to_owned();
                    crate::view::column()
                        .p_2()
                        .bg(rgb(crate::view::WASH))
                        .rounded_md()
                        .border_1()
                        .border_color(rgb(crate::view::LINE))
                        .child(
                            crate::view::row().justify_end().child(
                                Button::new(SharedString::from(format!("copy-{key}")))
                                    .ghost()
                                    .small()
                                    .label(crate::i18n::tr("复制代码"))
                                    .on_click(move |_, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            copy.clone(),
                                        ))
                                    }),
                            ),
                        )
                        .child(
                            div()
                                .font_family("Consolas")
                                .text_sm()
                                .child(SelectableText::new(key, code.to_owned())),
                        )
                        .into_any_element()
                }
            }
        }))
        .into_any_element()
}
fn rich_text(parsed: Inline, id: ElementId, state: &Snapshot) -> AnyElement {
    let text = parsed.text.as_str();
    let overlaps = |r: &Range<usize>| {
        parsed
            .code
            .iter()
            .any(|c| c.start < r.end && r.start < c.end)
    };
    let links: Vec<_> = links(text)
        .into_iter()
        .filter(|(r, _)| !overlaps(r))
        .collect();
    let mut marks = Vec::new();
    for r in &parsed.code {
        marks.push((
            r.clone(),
            HighlightStyle {
                background_color: Some(rgb(crate::view::CLOUD).into()),
                color: Some(rgb(crate::view::GREEN).into()),
                ..Default::default()
            },
        ));
    }
    for r in &parsed.bold {
        marks.push((
            r.clone(),
            HighlightStyle {
                font_weight: Some(FontWeight::BOLD),
                ..Default::default()
            },
        ));
    }
    for (range, who) in tags(text, state) {
        if overlaps(&range) {
            continue;
        }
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
                color: Some(
                    if mine {
                        rgb(0x925808)
                    } else if ColorRole::Mention.custom() {
                        ColorRole::Mention.foreground()
                    } else {
                        rgb(BLUE)
                    }
                    .into(),
                ),
                background_color: Some(
                    if mine {
                        rgb(0xffedbf)
                    } else {
                        ColorRole::Mention.color()
                    }
                    .into(),
                ),
                font_weight: Some(FontWeight::SEMIBOLD),
                ..Default::default()
            },
        ));
    }
    for (range, _) in &links {
        marks.push((
            range.clone(),
            HighlightStyle {
                color: Some(ColorRole::Link.color().into()),
                underline: Some(UnderlineStyle {
                    thickness: px(1.),
                    color: None,
                    wavy: false,
                }),
                ..Default::default()
            },
        ));
    }
    // TextRun lengths must describe each byte exactly once. A bold span
    // can contain a link or mention and therefore overlap its highlight.
    let marks: Vec<_> = if marks.len() > 1 {
        combine_highlights(marks, std::iter::empty()).collect()
    } else {
        marks
    };
    if links.is_empty() {
        return SelectableText::new(id, text.to_owned())
            .highlights(marks)
            .selection_color(rgb(BLUE).opacity(0.22).into())
            .into_any_element();
    }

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
                                rgb(BLUE).opacity(0.22),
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
    fn markdown_keeps_literal_code_and_masks_spoilers() {
        use super::{Block, blocks, inline};
        let text = inline("中文 **粗体** `**x**` ||https://hidden.example||", false);
        assert_eq!(text.text, "中文 粗体 **x** [••••]");
        assert!(links(&text.text).is_empty());
        assert_eq!(inline("||秘密||", true).text, "秘密");
        assert_eq!(
            blocks("```rust\nlet a=2;\n```"),
            vec![Block::Code("let a=2;")]
        );
        assert_eq!(inline("**unfinished", false).text, "**unfinished");
    }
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
