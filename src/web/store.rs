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

/// Tags that become a line break.
const BBCODE_BREAKS: &[&str] = &[
    "*", "br", "hr", "/p", "/h1", "/h2", "/h3", "/h4", "/h5", "/list", "/olist", "/quote", "/code",
    "/table", "/tr",
];

/// Drop BBCode tags and image paths.
pub fn strip_bbcode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    let mut in_media = false;
    while let Some(at) = rest.find('[') {
        let (text, tail) = rest.split_at(at);
        if !in_media {
            out.push_str(text);
        }
        rest = &tail[1..];
        // Backslash marks a literal bracket.
        if !in_media && out.ends_with('\\') {
            out.pop();
            out.push('[');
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
                } else if BBCODE_BREAKS.contains(&name.split(['=', ' ']).next().unwrap_or("")) {
                    out.push('\n');
                }
                rest = after;
            }
            None if !in_media => out.push('['),
            None => {}
        }
    }
    out.push_str(rest);
    let mut text = String::with_capacity(out.len());
    for line in out.lines().map(str::trim) {
        if !line.is_empty() || !text.ends_with("\n\n") {
            text.push_str(line);
            text.push('\n');
        }
    }
    text.trim().to_string()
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
        assert_eq!(strip_bbcode(raw), "Title\nFirst.\n\nSecond.\n\nOne\nTwo");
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
