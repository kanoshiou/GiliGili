use std::{
    borrow::Cow,
    collections::{BTreeMap, HashSet},
    num::NonZeroU64,
    ops::Range,
};

use app_core::{
    comments::{CommentLink, CommentLinkKind, Emote, mention_ranges},
    links::{LinkTarget, SHOP_SHORT_LINK_PREFIX, VideoId},
    pgc::SeasonLink,
};
use chrono::{DateTime, Datelike, Local, NaiveDateTime};
use url::Url;

use ui_core::content_links;

#[derive(Default)]
pub(super) struct CommentBody<'a> {
    pub fragments: Vec<Fragment<'a>>,
    pub additional_links: Vec<(String, InlineAction)>,
}

pub(super) enum Fragment<'a> {
    Text(&'a str),
    Emote(&'a Emote),
    Link {
        label: Cow<'a, str>,
        icon: Option<InlineIcon<'a>>,
        action: InlineAction,
    },
}

pub(super) enum InlineIcon<'a> {
    Remote(&'a str),
    Video,
    Comment,
    Search,
    Link,
}

enum InlineLink {
    Video(VideoId),
    Comment,
    Season,
    Short,
    Web,
}

impl InlineLink {
    fn from_url(url: &Url) -> Option<Self> {
        let target = LinkTarget::parse(url.as_str())?;
        if target.comment_anchor().is_some() {
            return Some(Self::Comment);
        }
        match target {
            LinkTarget::Video(link) => Some(Self::Video(link.id)),
            LinkTarget::Page(url) if is_bangumi(SeasonLink::from_url(&url)) => Some(Self::Season),
            LinkTarget::Short(url) if is_bangumi(SeasonLink::from_short_url(&url)) => Some(Self::Season),
            LinkTarget::Short(url) if !is_shop_short(&url) => Some(Self::Short),
            _ => None,
        }
    }

    fn presentation<'a>(
        &self,
        link: Option<&'a CommentLink>,
    ) -> (Option<Cow<'a, str>>, Option<InlineIcon<'a>>) {
        let title = link.and_then(|link| link.title.as_deref()).map(Cow::Borrowed);
        let icon = link.and_then(|link| link.icon.as_deref()).map(InlineIcon::Remote);
        match self {
            Self::Comment => (Some(Cow::Borrowed("查看评论")), Some(InlineIcon::Comment)),
            Self::Video(id) => {
                let title = title.unwrap_or_else(|| {
                    Cow::Owned(match id {
                        VideoId::Bv(id) => id.to_string(),
                        VideoId::Av(id) => format!("av{id}"),
                    })
                });
                (Some(title), icon.or(Some(InlineIcon::Video)))
            }
            Self::Season | Self::Short => (title, icon),
            Self::Web => (None, Some(InlineIcon::Link)),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum InlineAction {
    Open(Url),
    Mention(NonZeroU64),
    Seek(u64),
}

fn append_fragments<'a>(
    result: &mut Vec<Fragment<'a>>,
    text: &'a str,
    mut matches: Vec<(Range<usize>, Fragment<'a>)>,
) {
    matches.sort_by_key(|(range, _)| (range.start, std::cmp::Reverse(range.end)));
    let mut cursor = 0;
    for (range, part) in matches {
        if range.start < cursor {
            continue;
        }
        if cursor < range.start {
            result.push(Fragment::Text(&text[cursor..range.start]));
        }
        result.push(part);
        cursor = range.end;
    }
    if cursor < text.len() {
        result.push(Fragment::Text(&text[cursor..]));
    }
}

pub(super) fn emote_parts<'a>(
    message: &'a str,
    emotes: &'a BTreeMap<String, Emote>,
) -> Vec<Fragment<'a>> {
    let emotes = emotes
        .values()
        .filter(|emote| !emote.token.is_empty())
        .flat_map(|emote| {
            message
                .match_indices(&emote.token)
                .map(move |(start, token)| (start..start + token.len(), Fragment::Emote(emote)))
        });
    let mut parts = Vec::new();
    append_fragments(&mut parts, message, emotes.collect());
    parts
}

struct Prose<'a> {
    words: Vec<(&'a str, &'a CommentLink)>,
    timestamps: bool,
}

impl<'a> Prose<'a> {
    fn new(supplied: &'a BTreeMap<String, CommentLink>, seen: &HashSet<&Url>, timestamps: bool) -> Self {
        let mut words: Vec<_> = supplied
            .iter()
            .filter(|(token, link)| {
                !token.is_empty() && (link.kind != CommentLinkKind::Regular || !seen.contains(&link.url))
            })
            .map(|(token, link)| (token.as_str(), link))
            .collect();
        words.sort_by_key(|(token, _)| std::cmp::Reverse(token.len()));
        Self { words, timestamps }
    }

    fn append(
        &mut self,
        text: &'a str,
        mentions: &BTreeMap<String, NonZeroU64>,
        fragments: &mut Vec<Fragment<'a>>,
    ) {
        let mentions = mention_ranges(text, mentions).map(|(range, uid)| {
            let label = Cow::Borrowed(&text[range.clone()]);
            (
                range,
                Fragment::Link {
                    label,
                    icon: None,
                    action: InlineAction::Mention(uid),
                },
            )
        });
        let mut matches: Vec<_> = mentions.collect();
        if self.timestamps {
            matches.extend(content_links::timecodes(text).map(|(range, seconds)| {
                let label = Cow::Borrowed(&text[range.clone()]);
                (
                    range,
                    Fragment::Link {
                        label,
                        icon: None,
                        action: InlineAction::Seek(seconds),
                    },
                )
            }));
        }
        self.words.retain(|&(word, link)| {
            for (start, token) in text.match_indices(word) {
                let range = start..start + token.len();
                if matches
                    .iter()
                    .any(|(other, _)| other.start < range.end && range.start < other.end)
                {
                    continue;
                }
                let (icon, once) = match link.kind {
                    CommentLinkKind::Regular => (InlineIcon::Link, false),
                    CommentLinkKind::WordSearch { match_once } => (InlineIcon::Search, match_once),
                };
                matches.push((
                    range,
                    Fragment::Link {
                        label: Cow::Borrowed(token),
                        icon: Some(icon),
                        action: InlineAction::Open(link.url.clone()),
                    },
                ));
                if once {
                    return false;
                }
            }
            true
        });
        append_fragments(fragments, text, matches);
    }
}

pub(super) fn comment_body<'a>(
    message: &'a str,
    emotes: &'a BTreeMap<String, Emote>,
    mentions: &BTreeMap<String, NonZeroU64>,
    supplied: &'a BTreeMap<String, CommentLink>,
    timestamps: bool,
) -> CommentBody<'a> {
    let mut seen = HashSet::new();
    let mut parts = Vec::new();
    for part in emote_parts(message, emotes) {
        let Fragment::Text(text) = part else {
            parts.push(part);
            continue;
        };
        let links = content_links::in_prose_with_video_ids(text).map(|(range, url)| {
            let raw = &text[range.clone()];
            let entry = supplied
                .get(raw)
                .or_else(|| supplied.get(url.as_str()))
                .or_else(|| supplied.values().find(|link| link.url == url))
                .filter(|link| link.kind == CommentLinkKind::Regular);
            let supplied_url = entry.map(|link| &link.url).filter(|target| **target != url);
            let (target, kind) = if let Some(link) = entry
                && is_shop_short(&url)
                && (link.title.is_some() || link.icon.is_some())
            {
                (&link.url, InlineLink::Short)
            } else {
                inline_link(&url, supplied_url).unwrap_or((&url, InlineLink::Web))
            };
            if let Some(link) = entry {
                seen.insert(&link.url);
            }
            let (title, icon) = kind.presentation(entry);
            (
                range,
                Fragment::Link {
                    label: title.unwrap_or(Cow::Borrowed(raw)),
                    icon,
                    action: InlineAction::Open(target.clone()),
                },
            )
        });
        append_fragments(&mut parts, text, links.collect());
    }
    if !timestamps && supplied.is_empty() && mentions.is_empty() {
        return CommentBody { fragments: parts, additional_links: Vec::new() };
    }
    let mut body = CommentBody::default();
    let mut prose = Prose::new(supplied, &seen, timestamps);
    for part in parts {
        match part {
            Fragment::Text(text) => prose.append(text, mentions, &mut body.fragments),
            _ => body.fragments.push(part),
        }
    }
    for part in &body.fragments {
        if let Fragment::Link { action: InlineAction::Open(url), .. } = part {
            seen.insert(url);
        }
    }
    for (token, link) in supplied {
        if link.kind == CommentLinkKind::Regular && seen.insert(&link.url) {
            let label = link.title.as_ref().unwrap_or(token).clone();
            body.additional_links
                .push((label, InlineAction::Open(link.url.clone())));
        }
    }
    body
}

fn inline_link<'a>(url: &'a Url, supplied: Option<&'a Url>) -> Option<(&'a Url, InlineLink)> {
    if is_shop_short(url) {
        return None;
    }
    let source = InlineLink::from_url(url);
    let supplied = supplied.and_then(|url| Some((url, InlineLink::from_url(url)?)));
    match (source, supplied) {
        (Some(kind @ InlineLink::Comment), _) => Some((url, kind)),
        (_, Some(target @ (_, InlineLink::Comment))) => Some(target),
        (Some(kind @ InlineLink::Video(_)), _) => Some((url, kind)),
        (source, supplied) => supplied.or_else(|| Some((url, source?))),
    }
}

fn is_bangumi(season: Option<SeasonLink>) -> bool {
    matches!(season, Some(SeasonLink::Season(_) | SeasonLink::Episode(_)))
}

fn is_shop_short(url: &Url) -> bool {
    url.as_str()
        .split_once("://")
        .is_some_and(|(_, address)| address.starts_with(SHOP_SHORT_LINK_PREFIX))
}

pub(super) fn unicode_math(input: &str) -> String {
    let mut delimiters = Vec::new();
    let mut chars = input.char_indices().peekable();
    let mut escaped = false;
    while let Some((start, ch)) = chars.next() {
        if escaped {
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '$' {
            let mut width = 1_usize;
            while chars.next_if(|&(_, ch)| ch == '$').is_some() {
                width += 1;
            }
            delimiters.push((start, width));
        }
    }

    let mut result = String::with_capacity(input.len());
    let mut cursor = 0;
    let mut index = 0;
    while let Some((&(open, width), &(close, close_width))) =
        delimiters.get(index).zip(delimiters.get(index + 1))
    {
        index += 1;
        let leftover = close_width.saturating_sub(width);
        let split = (1..=2).contains(&leftover)
            && delimiters.get(index + 1).is_some_and(|&(_, next)| next == leftover);
        if width > 2 || width != close_width && !split {
            continue;
        }
        let body = &input[open + width..close];
        let end = close + width;
        if body.trim().is_empty() || width == 1 && currency(body, &input[end..]) {
            continue;
        }
        if let Some(rendered) = (Math { rest: body }).sequence(None, 0) {
            result.push_str(&input[cursor..open]);
            result.push_str(&rendered);
            cursor = end;
            if split {
                delimiters[index] = (end, leftover);
                continue;
            }
        } else if split {
            continue;
        }
        index += 1;
    }
    result.push_str(&input[cursor..]);
    result
}

fn currency(body: &str, after: &str) -> bool {
    let rest = body.trim_start_matches(|c: char| c.is_ascii_digit() || matches!(c, '.' | ','));
    if rest.len() == body.len() {
        return false;
    }
    let next_amount = after.starts_with(|c: char| c.is_ascii_digit());
    if rest.is_empty() {
        return next_amount;
    }
    rest.starts_with(|c: char| {
        c.is_whitespace() || matches!(c, '，' | '、' | '。' | '！' | '？' | '；' | '：')
    }) && (next_amount
        || body.ends_with(char::is_whitespace)
            && after
                .trim_start()
                .starts_with(|c: char| c.is_ascii_alphanumeric() || c == '\\'))
        && !rest
            .replace("\\$", "")
            .contains(['+', '-', '=', '*', '/', '^', '_', '\\', '{', '}', '(', ')'])
}

struct Math<'a> {
    rest: &'a str,
}

impl Math<'_> {
    fn next(&mut self) -> Option<char> {
        let ch = self.rest.chars().next()?;
        self.rest = &self.rest[ch.len_utf8()..];
        Some(ch)
    }

    fn sequence(&mut self, close: Option<char>, depth: usize) -> Option<String> {
        if depth > 32 {
            return None;
        }
        let mut result = String::new();
        while let Some(ch) = self.next() {
            if Some(ch) == close {
                return Some(result);
            }
            if matches!(ch, '^' | '_') {
                let argument = self.argument(depth + 1)?;
                result.push_str(&script(ch, &argument));
            } else {
                self.atom(ch, depth, &mut result)?;
            }
        }
        close.is_none().then_some(result)
    }

    fn atom(&mut self, ch: char, depth: usize, result: &mut String) -> Option<()> {
        match ch {
            '{' => result.push_str(&self.sequence(Some('}'), depth + 1)?),
            '}' => return None,
            '\\' => self.command(depth + 1, result)?,
            _ => result.push(ch),
        }
        Some(())
    }

    fn argument(&mut self, depth: usize) -> Option<String> {
        if depth > 32 {
            return None;
        }
        self.rest = self.rest.trim_start();
        let ch = self.next()?;
        if matches!(ch, '_' | '^') {
            return None;
        }
        let mut result = String::new();
        self.atom(ch, depth, &mut result)?;
        Some(result)
    }

    fn command(&mut self, depth: usize, result: &mut String) -> Option<()> {
        let source = self.rest;
        let tail = source.trim_start_matches(|c: char| c.is_ascii_alphabetic());
        let name = &source[..source.len() - tail.len()];
        if name.is_empty() {
            let ch = self.next()?;
            match ch {
                ',' | ':' | ';' | ' ' => result.push(' '),
                '!' => {}
                '{' | '}' | '$' | '%' | '#' | '&' | '_' | '|' => result.push(ch),
                _ => result.extend(['\\', ch]),
            }
            return Some(());
        }

        self.rest = tail.trim_start();
        if let Some(symbol) = symbol(name) {
            result.push_str(symbol);
            return Some(());
        }

        match name {
            "frac" | "dfrac" | "tfrac" | "binom" | "dbinom" | "tbinom" => {
                let a = self.argument(depth)?;
                let b = self.argument(depth)?;
                if name.ends_with("binom") {
                    result.push_str(&format!("C({a}, {b})"));
                } else {
                    result.push_str(&format!("{}/{}", fraction_part(&a), fraction_part(&b)));
                }
            }
            "sqrt" => {
                if let Some(tail) = self.rest.strip_prefix('[') {
                    self.rest = tail;
                    result.push_str(&script('^', &self.sequence(Some(']'), depth)?));
                }
                let radicand = self.argument(depth)?;
                result.push('√');
                if radicand.chars().count() == 1 || radicand.bytes().all(|c| c.is_ascii_digit()) {
                    result.push_str(&radicand);
                } else {
                    result.push_str(&format!("({radicand})"));
                }
            }
            "text" | "textrm" | "textbf" | "textit" | "mathrm" | "operatorname" => {
                result.push_str(&self.argument(depth)?);
            }
            "mathbb" | "mathbf" | "mathit" | "mathcal" | "mathfrak" => {
                let body = self.argument(depth)?;
                result.extend(body.chars().map(|ch| math_style(name, ch)));
            }
            "hat" | "bar" | "overline" | "vec" | "dot" | "ddot" | "tilde" => {
                let accent = match name {
                    "hat" => '\u{0302}',
                    "vec" => '\u{20d7}',
                    "dot" => '\u{0307}',
                    "ddot" => '\u{0308}',
                    "tilde" => '\u{0303}',
                    _ => '\u{0305}',
                };
                result.extend(self.argument(depth)?.chars().flat_map(|c| [c, accent]));
            }
            "left" | "right" | "middle" | "big" | "Big" | "bigg" | "Bigg" | "bigl" | "bigr" => {
                if let Some(tail) = self.rest.strip_prefix('.') {
                    self.rest = tail;
                }
            }
            "sin" | "cos" | "tan" | "cot" | "sec" | "csc" | "log" | "ln" | "exp" | "lim" | "min"
            | "max" | "det" | "gcd" => {
                result.push_str(name);
                if self.rest.len() < tail.len() {
                    result.push(' ');
                }
            }
            "pmod" => result.push_str(&format!("(mod {})", self.argument(depth)?)),
            "bmod" => result.push_str(" mod "),
            _ => {
                self.rest = tail;
                loop {
                    let remaining = self.rest.trim_start();
                    let Some(open) = remaining.chars().next().filter(|&c| matches!(c, '{' | '[')) else {
                        break;
                    };
                    self.rest = &remaining[1..];
                    self.sequence(Some(if open == '{' { '}' } else { ']' }), depth)?;
                }
                result.push('\\');
                result.push_str(&source[..source.len() - self.rest.len()]);
            }
        }
        Some(())
    }
}

fn script(marker: char, argument: &str) -> String {
    let (plain, converted) = if marker == '^' {
        (
            "0123456789+-=()abcdefghijklmnoprstuvwxyzABDEGHIJKLMNOPRTUVWαβγδεθιφχ",
            "⁰¹²³⁴⁵⁶⁷⁸⁹⁺⁻⁼⁽⁾ᵃᵇᶜᵈᵉᶠᵍʰⁱʲᵏˡᵐⁿᵒᵖʳˢᵗᵘᵛʷˣʸᶻᴬᴮᴰᴱᴳᴴᴵᴶᴷᴸᴹᴺᴼᴾᴿᵀᵁⱽᵂᵅᵝᵞᵟᵋᶿᶥᵠᵡ",
        )
    } else {
        (
            "0123456789+-=()aehijklmnoprstuvxβγρφχ",
            "₀₁₂₃₄₅₆₇₈₉₊₋₌₍₎ₐₑₕᵢⱼₖₗₘₙₒₚᵣₛₜᵤᵥₓᵦᵧᵨᵩᵪ",
        )
    };
    argument
        .chars()
        .map(|ch| {
            plain
                .chars()
                .position(|c| c == ch)
                .and_then(|i| converted.chars().nth(i))
        })
        .collect::<Option<String>>()
        .unwrap_or_else(|| format!("{marker}({argument})"))
}

fn fraction_part(value: &str) -> String {
    if value.chars().count() > 1 && value.contains(['+', '-', '−', '=', '/', ' ']) {
        format!("({value})")
    } else {
        value.to_owned()
    }
}

fn math_style(style: &str, ch: char) -> char {
    let (upper, lower, digit, exceptions) = match style {
        "mathbb" => (0x1d538, 0x1d552, Some(0x1d7d8), "CℂHℍNℕPℙQℚRℝZℤ"),
        "mathbf" => (0x1d400, 0x1d41a, Some(0x1d7ce), ""),
        "mathit" => (0x1d434, 0x1d44e, None, "hℎ"),
        "mathcal" => (0x1d49c, 0x1d4b6, None, "BℬEℰFℱHℋIℐLℒMℳRℛeℯgℊoℴ"),
        "mathfrak" => (0x1d504, 0x1d51e, None, "CℭHℌIℑRℜZℨ"),
        _ => return ch,
    };
    let mut exceptions = exceptions.chars();
    while let Some((base, styled)) = exceptions.next().zip(exceptions.next()) {
        if ch == base {
            return styled;
        }
    }
    let offset = match ch {
        'A'..='Z' => upper + u32::from(ch) - u32::from('A'),
        'a'..='z' => lower + u32::from(ch) - u32::from('a'),
        '0'..='9' if let Some(digit) = digit => digit + u32::from(ch) - u32::from('0'),
        _ => return ch,
    };
    char::from_u32(offset).unwrap_or(ch)
}

fn symbol(name: &str) -> Option<&'static str> {
    Some(match name {
        "alpha" => "α",
        "beta" => "β",
        "gamma" => "γ",
        "delta" => "δ",
        "epsilon" => "ϵ",
        "varepsilon" => "ε",
        "zeta" => "ζ",
        "eta" => "η",
        "theta" => "θ",
        "vartheta" => "ϑ",
        "iota" => "ι",
        "kappa" => "κ",
        "lambda" => "λ",
        "mu" => "μ",
        "nu" => "ν",
        "xi" => "ξ",
        "omicron" => "ο",
        "pi" => "π",
        "varpi" => "ϖ",
        "rho" => "ρ",
        "varrho" => "ϱ",
        "sigma" => "σ",
        "varsigma" => "ς",
        "tau" => "τ",
        "upsilon" => "υ",
        "phi" => "ϕ",
        "varphi" => "φ",
        "chi" => "χ",
        "psi" => "ψ",
        "omega" => "ω",
        "Gamma" => "Γ",
        "Delta" => "Δ",
        "Theta" => "Θ",
        "Lambda" => "Λ",
        "Xi" => "Ξ",
        "Pi" => "Π",
        "Sigma" => "Σ",
        "Upsilon" => "Υ",
        "Phi" => "Φ",
        "Psi" => "Ψ",
        "Omega" => "Ω",
        "times" => "×",
        "div" => "÷",
        "cdot" => "·",
        "ast" => "∗",
        "pm" => "±",
        "mp" => "∓",
        "le" | "leq" => "≤",
        "ge" | "geq" => "≥",
        "ne" | "neq" => "≠",
        "ll" => "≪",
        "gg" => "≫",
        "approx" => "≈",
        "equiv" => "≡",
        "sim" => "∼",
        "simeq" => "≃",
        "cong" => "≅",
        "propto" => "∝",
        "infty" => "∞",
        "sum" => "∑",
        "prod" => "∏",
        "int" => "∫",
        "iint" => "∬",
        "iiint" => "∭",
        "oint" => "∮",
        "partial" => "∂",
        "nabla" => "∇",
        "forall" => "∀",
        "exists" => "∃",
        "neg" | "lnot" => "¬",
        "emptyset" | "varnothing" => "∅",
        "in" => "∈",
        "notin" => "∉",
        "ni" => "∋",
        "subset" => "⊂",
        "subseteq" => "⊆",
        "supset" => "⊃",
        "supseteq" => "⊇",
        "cup" => "∪",
        "cap" => "∩",
        "land" | "wedge" => "∧",
        "lor" | "vee" => "∨",
        "to" | "rightarrow" => "→",
        "gets" | "leftarrow" => "←",
        "leftrightarrow" => "↔",
        "Rightarrow" | "implies" => "⇒",
        "Leftarrow" => "⇐",
        "Leftrightarrow" | "iff" => "⇔",
        "mapsto" => "↦",
        "uparrow" => "↑",
        "downarrow" => "↓",
        "angle" => "∠",
        "perp" => "⊥",
        "parallel" => "∥",
        "circ" => "∘",
        "degree" => "°",
        "ldots" | "dots" => "…",
        "cdots" => "⋯",
        "vdots" => "⋮",
        "ddots" => "⋱",
        "langle" => "⟨",
        "rangle" => "⟩",
        "lfloor" => "⌊",
        "rfloor" => "⌋",
        "lceil" => "⌈",
        "rceil" => "⌉",
        "lvert" | "rvert" | "vert" => "|",
        "lVert" | "rVert" | "Vert" => "‖",
        "quad" => "\u{2003}",
        "qquad" => "\u{2003}\u{2003}",
        "limits" | "nolimits" | "displaystyle" | "textstyle" | "scriptstyle" | "scriptscriptstyle" => "",
        _ => return None,
    })
}

pub(super) fn timestamp(seconds: u64) -> String {
    posted_time(seconds).map_or_else(String::new, |time| time.format("%Y-%m-%d %H:%M").to_string())
}

pub(super) fn timestamp_label(seconds: u64) -> String {
    posted_time(seconds).map_or_else(String::new, |time| {
        let pattern = if time.year() == Local::now().year() {
            "%m-%d %H:%M"
        } else {
            "%Y-%m-%d %H:%M"
        };
        time.format(pattern).to_string()
    })
}

fn posted_time(seconds: u64) -> Option<NaiveDateTime> {
    i64::try_from(seconds)
        .ok()
        .and_then(|seconds| DateTime::from_timestamp(seconds, 0))
        .and_then(|utc| {
            let offset = *utc.with_timezone(&Local).offset();
            utc.naive_utc().checked_add_offset(offset)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inline::Message;
    use ui_kit::ui::{BASE_REM_SIZE, INLINE_OBJECT};

    fn render(
        text: &str,
        supplied: &BTreeMap<String, CommentLink>,
        timestamps: bool,
    ) -> (Message, Vec<(String, InlineAction)>) {
        let emotes = BTreeMap::new();
        let body = comment_body(text, &emotes, &BTreeMap::new(), supplied, timestamps);
        (Message::from_fragments(body.fragments, BASE_REM_SIZE), body.additional_links)
    }

    fn link(url: &str) -> CommentLink {
        CommentLink {
            url: Url::parse(url).unwrap(),
            title: None,
            icon: None,
            kind: CommentLinkKind::Regular,
        }
    }

    fn emote(token: &str) -> Emote {
        Emote {
            token: token.into(),
            label: "Love".into(),
            url: "https://i0.hdslb.com/emote.png".into(),
            size: app_core::comments::EmoteSize::Large,
        }
    }

    #[test]
    fn each_mention_is_clickable_and_extra_at_signs_remain_plain() {
        let uid = NonZeroU64::new(570041658).unwrap();
        let mentions = BTreeMap::from([("sl星宫六喰".into(), uid)]);
        let text = "@sl星宫六喰 @sl星宫六喰 @@@@@@@@sl星宫六喰";
        let empty = BTreeMap::new();
        let links = BTreeMap::new();
        let body = comment_body(text, &empty, &mentions, &links, false);
        assert!(body.additional_links.is_empty());
        let rendered = Message::from_fragments(body.fragments, BASE_REM_SIZE);
        assert_eq!(rendered.text().as_ref(), text);
        assert_eq!(
            rendered.actions().collect::<Vec<_>>(),
            [("@sl星宫六喰", &InlineAction::Mention(uid)); 3]
        );
    }

    #[test]
    fn a_user_name_in_a_query_does_not_split_the_url_or_steal_the_real_mention() {
        let uid = NonZeroU64::MIN;
        let mentions = BTreeMap::from([("Alice".into(), uid)]);
        let url = "https://example.org/?to=@Alice&at=1:20";
        let text = format!("{url}，@Alice 1:20");
        let emotes = BTreeMap::new();
        let links = BTreeMap::new();
        let body = comment_body(&text, &emotes, &mentions, &links, true);
        let rendered = Message::from_fragments(body.fragments, BASE_REM_SIZE);
        assert_eq!(
            rendered.actions().collect::<Vec<_>>(),
            [
                (url, &InlineAction::Open(link(url).url)),
                ("@Alice", &InlineAction::Mention(uid)),
                ("1:20", &InlineAction::Seek(80)),
            ]
        );
    }

    #[test]
    fn supplied_text_links_are_actionable_at_their_original_positions() {
        let url = "https://example.org/event";
        let supplied = BTreeMap::from([("活动详情".into(), link(url))]);
        let (rendered, additional) = render("点击活动详情了解更多", &supplied, false);
        assert_eq!(
            rendered.actions().collect::<Vec<_>>(),
            [("活动详情", &InlineAction::Open(link(url).url))]
        );
        assert!(additional.is_empty());
    }

    #[test]
    fn visible_external_address_is_the_actual_destination() {
        let url = "https://example.org/a";
        let supplied = BTreeMap::from([(url.into(), link("https://example.org/b"))]);
        let (rendered, _) = render(url, &supplied, false);
        assert_eq!(rendered.actions().next(), Some((url, &InlineAction::Open(link(url).url))));
    }

    #[test]
    fn adjacent_emotes_are_not_part_of_an_external_url() {
        let token = "[Mygo表情包_Love]";
        let url = "https://game.bilibili.com/bdon/xmascamp1209/";
        let text = format!("更多活动详情查看：{url}{token}{token}");
        let emotes = BTreeMap::from([(token.to_owned(), emote(token))]);
        let links = BTreeMap::new();
        let body = comment_body(&text, &emotes, &BTreeMap::new(), &links, true);
        assert!(body.additional_links.is_empty());
        let rendered = Message::from_fragments(body.fragments, BASE_REM_SIZE);
        assert_eq!(
            rendered.text().as_ref(),
            format!("更多活动详情查看：{INLINE_OBJECT}{url}{INLINE_OBJECT}{INLINE_OBJECT}")
        );
        assert_eq!(
            rendered.actions().collect::<Vec<_>>(),
            [(url, &InlineAction::Open(link(url).url))]
        );
        assert!(rendered.has_images());
    }

    #[test]
    fn words_and_timestamps_skip_mentions_emotes_and_link_destinations() {
        let uid = NonZeroU64::MIN;
        let mentions = BTreeMap::from([("Love".into(), uid)]);
        let emotes = BTreeMap::from([("[Love]".into(), emote("[Love]"))]);
        let search = "https://search.bilibili.com/all?keyword=Love";
        let links = BTreeMap::from([(
            "Love".into(),
            CommentLink {
                kind: CommentLinkKind::WordSearch { match_once: true },
                ..link(search)
            },
        )]);
        let text = "@Love[Love] https://example.org/Love[Love]Love 1:23[Love]Love";
        let body = comment_body(text, &emotes, &mentions, &links, true);
        assert!(body.additional_links.is_empty());
        let rendered = Message::from_fragments(body.fragments, BASE_REM_SIZE);
        assert_eq!(
            rendered.actions().collect::<Vec<_>>(),
            [
                ("@Love", &InlineAction::Mention(uid)),
                (
                    "https://example.org/Love",
                    &InlineAction::Open(link("https://example.org/Love").url)
                ),
                ("Love", &InlineAction::Open(link(search).url)),
                ("1:23", &InlineAction::Seek(83))
            ]
        );
    }

    #[test]
    fn word_search_keeps_the_original_text_and_respects_match_once() {
        let url = "https://search.bilibili.com/all?keyword=Rust+GPUI";
        for match_once in [true, false] {
            let supplied = BTreeMap::from([(
                "关键词".into(),
                CommentLink {
                    kind: CommentLinkKind::WordSearch { match_once },
                    title: Some("Rust GPUI".into()),
                    icon: Some("https://i0.hdslb.com/search.png".into()),
                    ..link(url)
                },
            )]);
            let (message, additional_links) = render("关键词在这里，关键词。", &supplied, false);
            assert!(additional_links.is_empty());
            let second = if match_once {
                String::new()
            } else {
                INLINE_OBJECT.to_string()
            };
            assert_eq!(
                message.text().as_ref(),
                format!("关键词{INLINE_OBJECT}在这里，关键词{second}。")
            );
            assert!(message.has_images());
            assert_eq!(message.actions().count(), if match_once { 1 } else { 2 });
            for (label, action) in message.actions() {
                assert_eq!(label, "关键词");
                assert_eq!(action, &InlineAction::Open(link(url).url));
            }
        }
    }

    #[test]
    fn external_links_stay_inline_at_every_occurrence_with_a_leading_icon() {
        let url = "https://example.org/page?a=1&b=2#intro";
        let supplied =
            BTreeMap::from([("相关视频".into(), link(url)), ("另一个标题".into(), link(url))]);
        let message = format!("首曝 {url}，预告见 {url}。");
        let (rendered, additional_links) = render(&message, &supplied, false);
        assert!(additional_links.is_empty());
        assert_eq!(
            rendered.text().as_ref(),
            format!("首曝 {INLINE_OBJECT}{url}，预告见 {INLINE_OBJECT}{url}。")
        );
        assert_eq!(
            rendered.actions().collect::<Vec<_>>(),
            [(url, &InlineAction::Open(link(url).url)); 2]
        );
    }

    #[test]
    fn comment_links_include_recognized_app_urls_from_messages_and_the_api() {
        let raw = "bilibili://video/123?p=2&t=37";
        let message = format!("预告见 {raw}。bilibili://unsupported/123");
        let supplied = BTreeMap::from([
            ("预告".into(), link(raw)),
            ("作者".into(), link("bilibili://space/456")),
        ]);
        let (rendered, additional_links) = render(&message, &supplied, false);
        assert_eq!(rendered.actions().next(), Some(("av123", &InlineAction::Open(link(raw).url))));
        assert!(rendered.text().ends_with("。bilibili://unsupported/123"));
        assert_eq!(
            additional_links,
            [("作者".to_owned(), InlineAction::Open(link("bilibili://space/456").url))]
        );
    }

    #[test]
    fn keeps_bangumi_links_in_place_and_seeks_only_video_timecodes() {
        let episode = "https://b23.tv/ep173181";
        let season = "https://b23.tv/ss1512";
        let message = format!(
            "[派对]\n0:50 {episode} 雏鹤爱\n1:01{season} 泽村英梨梨\n111. 普通文本\n2:50 {episode}"
        );
        let supplied = BTreeMap::from([(
            episode.into(),
            CommentLink {
                title: Some("龙王的工作！".into()),
                icon: Some("https://i0.hdslb.com/play.png".into()),
                ..link(episode)
            },
        )]);
        assert_eq!(render(&message, &supplied, false).0.actions().count(), 3);
        let emote = app_core::comments::Emote {
            token: "[派对]".into(),
            label: "派对".into(),
            url: "https://i0.hdslb.com/emote.png".into(),
            size: app_core::comments::EmoteSize::Small,
        };
        let emotes = BTreeMap::from([(emote.token.clone(), emote)]);
        let body = comment_body(&message, &emotes, &BTreeMap::new(), &supplied, true);
        assert!(body.additional_links.is_empty());
        let rendered = Message::from_fragments(body.fragments, BASE_REM_SIZE);
        let actions = rendered.actions().collect::<Vec<_>>();
        assert_eq!(actions[0].1, &InlineAction::Seek(50));
        assert_eq!(actions[1].1, &InlineAction::Open(link(episode).url));
        assert_eq!(actions[2].1, &InlineAction::Seek(61));
        assert_eq!(actions[3].1, &InlineAction::Open(link(season).url));
        assert!(rendered.text().starts_with(INLINE_OBJECT));
        assert_eq!(
            rendered.actions().map(|(label, _)| label).collect::<Vec<_>>(),
            ["0:50", "龙王的工作！", "1:01", season, "2:50", "龙王的工作！"]
        );
        assert!(rendered.text().contains("龙王的工作！ 雏鹤爱\n1:01"));
    }

    #[test]
    fn promotes_video_and_comment_targets_without_losing_explicit_navigation() {
        let bvid = "BV1gciBYWE8H";
        let video = "https://www.bilibili.com/video/BV1gciBYWE8H";
        let part = "https://b23.tv/BV1gciBYWE8H?p=2&t=90";
        let reply = "https://www.bilibili.com/video/BV1gciBYWE8H#reply123";
        let shared_reply = "bilibili://comment/detail/1/113605760516428/123?anchor=124";
        let short_reply = "https://b23.tv/reply-example";
        let unknown = "https://b23.tv/cm-cmt-1-1Swr5ybn5G5";
        let shop = "https://b23.tv/mall-example";
        let message = format!("{bvid}、av123、{part}、{reply}、{short_reply}、{unknown}\n商品 {shop}");
        let supplied = BTreeMap::from([
            (bvid.into(), CommentLink { title: Some("视频标题".into()), ..link(video) }),
            (part.into(), link(video)),
            (reply.into(), link(video)),
            (short_reply.into(), link(shared_reply)),
        ]);
        let (rendered, additional_links) = render(&message, &supplied, false);
        assert!(additional_links.is_empty());
        let actions = rendered.actions().collect::<Vec<_>>();
        assert_eq!(
            actions.iter().map(|(label, _)| *label).collect::<Vec<_>>(),
            ["视频标题", "av123", bvid, "查看评论", "查看评论", unknown, shop]
        );
        assert_eq!(actions[2].1, &InlineAction::Open(link(part).url));
        assert_eq!(actions[3].1, &InlineAction::Open(link(reply).url));
        assert_eq!(actions[4].1, &InlineAction::Open(link(shared_reply).url));
    }

    #[test]
    fn renders_reservation_and_product_labels_at_their_original_positions() {
        let reservation = "https://b23.tv/reservation";
        let product = "https://b23.tv/mall-coupon";
        let destination = "https://gaoneng.bilibili.com/tetris/page/?pageId=42";
        let message = format!("{product} 商品说明\n游戏上线！ {reservation}");
        let supplied = BTreeMap::from([
            (
                product.into(),
                CommentLink {
                    title: Some("领取优惠券".into()),
                    ..link(destination)
                },
            ),
            (
                reservation.into(),
                CommentLink {
                    title: Some("立即预约".into()),
                    ..link(reservation)
                },
            ),
        ]);
        let (rendered, additional_links) = render(&message, &supplied, false);
        assert!(additional_links.is_empty());
        assert_eq!(rendered.text().as_ref(), "领取优惠券 商品说明\n游戏上线！ 立即预约");
        assert_eq!(
            rendered.actions().next(),
            Some(("领取优惠券", &InlineAction::Open(link(destination).url)))
        );
    }

    #[test]
    fn math_keeps_non_formula_text_and_preserves_unknown_macros() {
        assert_eq!(
            unicode_math(
                r"价格 $10 到 $20，\$ 保留。公式 $\alpha_i^2+\frac{1+x}{\sqrt[3]{8}}$，$$\mathbb{R}\cup\{0\}$$，$\custom{\alpha}$"
            ),
            r"价格 $10 到 $20，\$ 保留。公式 αᵢ²+(1+x)/³√8，ℝ∪{0}，\custom{\alpha}"
        );
        assert_eq!(unicode_math(r"原样 $\frac{1}{2$ 和 $"), r"原样 $\frac{1}{2$ 和 $");
        assert_eq!(unicode_math(r"$x^2$ 与 \$x$"), r"x² 与 \$x$");
        assert_eq!(unicode_math(r"$x^2$$y_2$ / $$1+2$$$z^3$"), "x²y₂ / 1+2z³");
        assert_eq!(unicode_math("$5、$10、$20"), "$5、$10、$20");
    }
}
