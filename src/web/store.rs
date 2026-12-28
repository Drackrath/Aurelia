//! Storefront lookup for `info --extended` requirements.
//!
//! System requirements exist only in `appdetails`;
//! everything else `--extended` shows comes over the CM.

use crate::core::error::{ErrorKind, TypedError};
use anyhow::{Context, Result};
use serde::Deserialize;
use std::collections::HashMap;

/// Minimum / recommended requirement lines and the store DRM notice.
#[derive(Debug, Clone, Default)]
pub struct Requirements {
    pub minimum: Vec<String>,
    pub recommended: Vec<String>,
    pub drm_notice: Option<String>,
}

#[derive(Deserialize)]
struct Envelope {
    success: bool,
    data: Option<RawRequirements>,
}

#[derive(Deserialize)]
struct RawRequirements {
    // Object `{minimum, recommended}` or empty array.
    #[serde(default)]
    pc_requirements: serde_json::Value,
    #[serde(default)]
    linux_requirements: serde_json::Value,
    #[serde(default)]
    mac_requirements: serde_json::Value,
    #[serde(default)]
    drm_notice: Option<String>,
}

/// Fetch requirements (`filters=` is ignored for these keys).
pub async fn fetch_requirements(
    client: &reqwest::Client,
    app_id: u32,
    language: &str,
    country: &str,
) -> Result<Option<Requirements>> {
    let cc = country.to_ascii_lowercase();
    let url = format!(
        "https://store.steampowered.com/api/appdetails?appids={app_id}&l={language}&cc={cc}"
    );
    let resp = crate::core::net::send_with_retry(client, client.get(&url))
        .await
        .with_context(|| format!("failed requesting requirements for app {app_id}"))?;
    let map: HashMap<String, Envelope> = resp.json().await.map_err(|e| {
        TypedError::new(
            ErrorKind::SourceChanged,
            format!("failed parsing requirements for app {app_id}: {e}"),
        )
    })?;
    let Some(env) = map.get(&app_id.to_string()) else {
        return Ok(None);
    };
    let Some(data) = env.data.as_ref().filter(|_| env.success) else {
        return Ok(None);
    };

    Ok(Some(requirements_from(data)))
}

/// Turn one `appdetails` payload into the extended store fields.
fn requirements_from(data: &RawRequirements) -> Requirements {
    // Prefer Windows, then Linux, then macOS.
    let block = [
        &data.pc_requirements,
        &data.linux_requirements,
        &data.mac_requirements,
    ]
    .into_iter()
    .find(|v| v.get("minimum").is_some() || v.get("recommended").is_some());
    let lines = |key: &str| {
        block
            .and_then(|req| req.get(key))
            .and_then(|v| v.as_str())
            .map(requirements_lines)
            .unwrap_or_default()
    };

    Requirements {
        minimum: lines("minimum"),
        recommended: lines("recommended"),
        drm_notice: data.drm_notice.as_deref().and_then(drm_notice_text),
    }
}

/// Store DRM notice HTML → plain text.
fn drm_notice_text(html: &str) -> Option<String> {
    let normalized = html
        .replace("<br>", "\n")
        .replace("<br/>", "\n")
        .replace("<br />", "\n");
    let text = strip_html(&normalized);
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// HTML blob → clean "Label: value" lines.
fn requirements_lines(html: &str) -> Vec<String> {
    let normalized = html
        .replace("</li>", "\n")
        .replace("</ul>", "\n")
        .replace("<br>", "\n")
        .replace("<br/>", "\n")
        .replace("<br />", "\n");

    strip_html(&normalized)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .filter(|line| {
            !line.eq_ignore_ascii_case("Minimum:") && !line.eq_ignore_ascii_case("Recommended:")
        })
        .map(String::from)
        .collect()
}

/// Strip tags and decode the entities Steam uses.
pub fn strip_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
        .replace("\r\n", "\n")
        .trim()
        .to_string()
}

/// Formatting tags Steam descriptions use.
const BBCODE_TAGS: &[&str] = &[
    "*",
    "b",
    "i",
    "u",
    "p",
    "c",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "hr",
    "br",
    "url",
    "img",
    "list",
    "olist",
    "quote",
    "code",
    "noparse",
    "spoiler",
    "strike",
    "table",
    "tr",
    "th",
    "td",
    "video",
    "previewyoutube",
    "expand",
    "carousel",
    "dynamiclink",
];

/// Tags that end a line.
const BBCODE_LINE_ENDS: &[&str] = &[
    "br", "hr", "/p", "/h1", "/h2", "/h3", "/h4", "/h5", "/list", "/olist", "/quote", "/code",
    "/table", "/tr",
];

/// Tags that start on their own line.
const BBCODE_LINE_STARTS: &[&str] = &["*", "table", "tr", "code"];

/// Text built up by [`strip_bbcode`].
#[derive(Default)]
struct PlainText {
    text: String,
    /// Where the current block starts.
    block: usize,
    /// Byte ranges holding `[code]`.
    code: Vec<std::ops::Range<usize>>,
}

impl PlainText {
    fn apply_tag(&mut self, name: &str) {
        if name == "td" || name == "th" {
            self.trim_block();
            if !self.at_line_start() {
                self.text.push_str(" | ");
            }
        } else if BBCODE_LINE_ENDS.contains(&name) {
            // Line breaks before the tag don't count.
            if name.starts_with('/') {
                self.trim_block();
            }
            self.end_line();
        } else if BBCODE_LINE_STARTS.contains(&name) && !self.at_line_start() {
            self.end_line();
        }
        match name {
            // Unclosed code runs to the end.
            "code" => self.code.push(self.text.len()..usize::MAX),
            "/code" => {
                if let Some(range) = self.code.last_mut() {
                    range.end = range.end.min(self.text.len());
                }
            }
            _ => {}
        }
    }

    fn end_line(&mut self) {
        self.text.push('\n');
        self.block = self.text.len();
    }

    /// Drop whitespace the block ends with.
    fn trim_block(&mut self) {
        let kept = self.text[self.block..].trim_end().len();
        self.text.truncate(self.block + kept);
    }

    fn at_line_start(&self) -> bool {
        let line = self.text.trim_end_matches([' ', '\t']);
        line.is_empty() || line.ends_with('\n')
    }

    /// Trimmed lines, one blank at most.
    fn finish(self) -> String {
        let mut out = String::with_capacity(self.text.len());
        let mut start = 0;
        for line in self.text.split_inclusive('\n') {
            // Code keeps its indentation.
            let line_text = if self.code.iter().any(|range| range.contains(&start)) {
                line.trim_end()
            } else {
                line.trim()
            };
            start += line.len();
            if !line_text.is_empty() || !out.ends_with("\n\n") {
                out.push_str(line_text);
                out.push('\n');
            }
        }
        out.trim_end().trim_start_matches('\n').to_string()
    }
}

/// Drop BBCode tags and image paths.
pub fn strip_bbcode(input: &str) -> String {
    let mut out = PlainText::default();
    let mut rest = input;
    let mut in_media = false;
    while let Some(at) = rest.find('[') {
        let (text, tail) = rest.split_at(at);
        if !in_media {
            out.text.push_str(text);
        }
        rest = &tail[1..];
        // Backslash marks a literal bracket.
        if !in_media && out.text.ends_with('\\') {
            out.text.pop();
            out.text.push('[');
            continue;
        }
        let tag = tail[1..].split_once(']').filter(|(body, _)| {
            let name = body.trim_start_matches('/');
            let name = name.split(['=', ' ']).next().unwrap_or_default();
            BBCODE_TAGS.contains(&name.to_ascii_lowercase().as_str())
        });
        match tag {
            Some((body, after)) => {
                let name = body.to_ascii_lowercase();
                if name.starts_with("img") {
                    in_media = after.to_ascii_lowercase().contains("[/img]");
                } else if name == "/img" {
                    in_media = false;
                } else if !in_media {
                    out.apply_tag(name.split(['=', ' ']).next().unwrap_or_default());
                }
                rest = after;
            }
            None if !in_media => out.text.push('['),
            None => {}
        }
    }
    out.text.push_str(rest);
    out.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_bbcode_but_keeps_brackets() {
        let text = "[h2]Hi[/h2]\r\n[img]{STEAM_APP_IMAGE}/a.png[/img][url=https://x.y]link[/url] [Beta] \\[b] [*]one";
        assert_eq!(strip_bbcode(text), "Hi\n\nlink [Beta] [b]\none");
        assert_eq!(strip_bbcode("a [ b"), "a [ b");
    }

    #[test]
    fn bbcode_becomes_paragraphs() {
        let raw = "[h2]Title[/h2][p]First.[/p][p][/p][p]Second.[/p][list][*]One[*]Two[/list]";
        assert_eq!(strip_bbcode(raw), "Title\nFirst.\n\nSecond.\nOne\nTwo");
    }

    #[test]
    fn bbcode_list_items_stay_together() {
        for raw in [
            "[*]One\r\n[*]Two",
            "[list][*][p]One[/p][/*][*][p]Two[/p][/*][/list]",
            "[list][*][p]One\r\n[/p][/*][*][p]Two\r\n[/p][/*][/list]",
        ] {
            assert_eq!(strip_bbcode(raw), "One\nTwo", "{raw}");
        }
    }

    #[test]
    fn bbcode_code_keeps_indentation() {
        let raw = "Run:[code]if x:\n    y()\n[/code]  Done[code]  z[/code]";
        assert_eq!(strip_bbcode(raw), "Run:\nif x:\n    y()\nDone\n  z");
        assert_eq!(strip_bbcode("[code]  a\n  b"), "  a\n  b");
    }

    #[test]
    fn bbcode_table_cells_are_separated() {
        let raw = "Specs[table]\n[tr]\n[th]OS[/th]\n[th]RAM[/th]\n[/tr]\n\
                   [tr][td]Linux[/td][td]8 GB[/td][/tr][/table]";
        assert_eq!(strip_bbcode(raw), "Specs\nOS | RAM\nLinux | 8 GB");
    }

    fn raw(json: &str) -> RawRequirements {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn strips_the_drm_notice_html() {
        let data = raw(r#"{"drm_notice":"Denuvo Anti-tamper<br>5 PCs","pc_requirements":{}}"#);
        assert_eq!(
            requirements_from(&data).drm_notice.as_deref(),
            Some("Denuvo Anti-tamper\n5 PCs")
        );
    }

    #[test]
    fn absent_drm_notice_stays_none() {
        let data = raw(r#"{"pc_requirements":{}}"#);
        assert_eq!(requirements_from(&data).drm_notice, None);
    }
}
