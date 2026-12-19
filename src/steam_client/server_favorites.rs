//! Favorite and recent game servers.
//!
//! Steam keeps them in app 7's Cloud.

use std::net::Ipv4Addr;

use anyhow::{Result, anyhow, bail};

/// App holding the server browser's files.
pub const BROWSER_APP: u32 = 7;
pub const LIST_FILE: &str = "serverbrowser_hist.vdf";
/// `k_unFavoriteFlagFavorite`.
pub const FAVORITE: u32 = 1;
/// `k_unFavoriteFlagHistory`.
pub const HISTORY: u32 = 2;
/// More entries are refused.
pub const MAX_SERVERS: usize = 512;

const SECTIONS: [(&str, u32); 2] = [("favorites", FAVORITE), ("history", HISTORY)];

/// Text KeyValues, order kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Value {
    Text(String),
    Section(Vec<(String, Value)>),
}

/// One listed server.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FavoriteServer {
    pub app_id: u32,
    /// Host byte order.
    pub ip: u32,
    pub conn_port: u16,
    pub query_port: u16,
    pub flags: u32,
    pub last_played: u32,
}

/// Change to the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FavoriteEdit {
    Add(FavoriteServer),
    Remove(FavoriteServer),
}

/// The file, unknown keys included.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerList {
    root: Vec<(String, Value)>,
}

struct Reader<'a> {
    rest: std::iter::Peekable<std::str::Chars<'a>>,
}

#[derive(Debug, PartialEq)]
enum Token {
    Text(String),
    Open,
    Close,
    End,
}

impl Reader<'_> {
    fn next(&mut self) -> Result<Token> {
        while self.rest.next_if(|c| c.is_whitespace()).is_some() {}
        match self.rest.next() {
            None => Ok(Token::End),
            Some('{') => Ok(Token::Open),
            Some('}') => Ok(Token::Close),
            Some('"') => {
                let mut out = String::new();
                loop {
                    match self.rest.next() {
                        None => bail!("unterminated string in the list"),
                        Some('"') => return Ok(Token::Text(out)),
                        Some('\\') => match self.rest.next() {
                            Some('n') => out.push('\n'),
                            Some('t') => out.push('\t'),
                            Some(c) => out.push(c),
                            None => bail!("unterminated string in the list"),
                        },
                        Some(c) => out.push(c),
                    }
                }
            }
            Some(c) => bail!("unexpected {c:?} in the list"),
        }
    }

    /// Pairs until the closing brace.
    fn section(&mut self, depth: u8) -> Result<Vec<(String, Value)>> {
        if depth > 8 {
            bail!("list is nested too deeply");
        }
        let mut out = Vec::new();
        loop {
            let key = match self.next()? {
                Token::Text(key) => key,
                Token::Close => return Ok(out),
                other => bail!("unexpected {other:?} in the list"),
            };
            let value = match self.next()? {
                Token::Text(text) => Value::Text(text),
                Token::Open => Value::Section(self.section(depth + 1)?),
                other => bail!("unexpected {other:?} in the list"),
            };
            out.push((key, value));
        }
    }
}

/// One named root section, or nothing.
pub(super) fn read_pairs(text: &str) -> Result<Vec<(String, Value)>> {
    let mut reader = Reader {
        rest: text.trim_start_matches('\u{feff}').chars().peekable(),
    };
    let name = match reader.next()? {
        Token::End => return Ok(Vec::new()),
        Token::Text(name) => name,
        other => bail!("unexpected {other:?} in the list"),
    };
    if reader.next()? != Token::Open {
        bail!("{name} has no list");
    }
    Ok(vec![(name, Value::Section(reader.section(0)?))])
}

fn escape(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\t', "\\t")
}

pub(super) fn write_section(out: &mut String, pairs: &[(String, Value)], depth: usize) {
    let pad = "\t".repeat(depth);
    for (key, value) in pairs {
        match value {
            Value::Text(text) => {
                out.push_str(&format!(
                    "{pad}\"{}\"\t\t\"{}\"\n",
                    escape(key),
                    escape(text)
                ));
            }
            Value::Section(inner) => {
                out.push_str(&format!("{pad}\"{}\"\n{pad}{{\n", escape(key)));
                write_section(out, inner, depth + 1);
                out.push_str(&format!("{pad}}}\n"));
            }
        }
    }
}

pub(super) fn text_of<'a>(entry: &'a [(String, Value)], key: &str) -> Option<&'a str> {
    entry.iter().find_map(|(k, v)| match v {
        Value::Text(t) if k.eq_ignore_ascii_case(key) => Some(t.as_str()),
        _ => None,
    })
}

fn set_text(entry: &mut Vec<(String, Value)>, key: &str, text: String) {
    let found = entry.iter_mut().find(|(k, _)| k.eq_ignore_ascii_case(key));
    match found {
        Some((_, v)) => *v = Value::Text(text),
        None => entry.push((key.to_string(), Value::Text(text))),
    }
}

fn server_of(entry: &[(String, Value)], flags: u32) -> Option<FavoriteServer> {
    let (ip, port) = text_of(entry, "address")?.split_once(':')?;
    let conn_port = port.parse().ok()?;
    let number = |key| text_of(entry, key).and_then(|t| t.parse::<u32>().ok());
    Some(FavoriteServer {
        app_id: number("appid").unwrap_or(0),
        ip: ip.parse::<Ipv4Addr>().ok()?.into(),
        conn_port,
        query_port: number("queryport")
            .and_then(|p| u16::try_from(p).ok())
            .filter(|p| *p != 0)
            .unwrap_or(conn_port),
        flags,
        last_played: number("LastPlayed").unwrap_or(0),
    })
}

/// Same server, other details aside.
fn same(a: &FavoriteServer, b: &FavoriteServer) -> bool {
    (a.app_id, a.ip, a.conn_port) == (b.app_id, b.ip, b.conn_port)
}

impl ServerList {
    /// Empty text is an empty list.
    pub fn parse(text: &str) -> Result<Self> {
        let mut reader = Reader {
            rest: text.trim_start_matches('\u{feff}').chars().peekable(),
        };
        let root = match reader.next()? {
            Token::End => Vec::new(),
            Token::Text(name) if name.eq_ignore_ascii_case("filters") => {
                if reader.next()? != Token::Open {
                    bail!("{LIST_FILE} has no list");
                }
                reader.section(0)?
            }
            other => bail!("unexpected {other:?} in {LIST_FILE}"),
        };
        Ok(Self { root })
    }

    pub fn to_text(&self) -> String {
        let mut out = String::from("\"Filters\"\n{\n");
        write_section(&mut out, &self.root, 1);
        out.push_str("}\n");
        out
    }

    /// Favorites and history, flags merged.
    pub fn servers(&self) -> Vec<FavoriteServer> {
        let mut out: Vec<FavoriteServer> = Vec::new();
        for (name, flag) in SECTIONS {
            for (key, value) in &self.root {
                let Value::Section(entries) = value else {
                    continue;
                };
                if !key.eq_ignore_ascii_case(name) {
                    continue;
                }
                for (_, entry) in entries {
                    let Value::Section(entry) = entry else {
                        continue;
                    };
                    let Some(server) = server_of(entry, flag) else {
                        continue;
                    };
                    match out.iter_mut().find(|s| same(s, &server)) {
                        Some(known) => known.flags |= flag,
                        None => out.push(server),
                    }
                }
            }
        }
        out.truncate(MAX_SERVERS);
        out
    }

    fn section_mut(&mut self, name: &str) -> Result<&mut Vec<(String, Value)>> {
        let at = self
            .root
            .iter()
            .position(|(k, _)| k.eq_ignore_ascii_case(name));
        let at = at.unwrap_or_else(|| {
            self.root
                .push((name.to_string(), Value::Section(Vec::new())));
            self.root.len() - 1
        });
        match &mut self.root[at].1 {
            Value::Section(entries) => Ok(entries),
            Value::Text(_) => Err(anyhow!("{LIST_FILE}: {name} is not a list")),
        }
    }

    /// Applies an edit; true if changed.
    pub fn apply(&mut self, edit: &FavoriteEdit) -> Result<bool> {
        let before = self.clone();
        match edit {
            FavoriteEdit::Add(server) => {
                for (name, flag) in SECTIONS {
                    if server.flags & flag != 0 {
                        self.add(name, server)?;
                    }
                }
            }
            FavoriteEdit::Remove(server) => {
                for (name, flag) in SECTIONS {
                    if server.flags & flag != 0 {
                        self.section_mut(name)?.retain(|(_, entry)| {
                            let Value::Section(entry) = entry else {
                                return true;
                            };
                            !server_of(entry, flag).is_some_and(|s| same(&s, server))
                        });
                    }
                }
            }
        }
        Ok(self.root != before.root)
    }

    fn add(&mut self, name: &str, server: &FavoriteServer) -> Result<()> {
        let entries = self.section_mut(name)?;
        let known = entries.iter_mut().find_map(|(_, entry)| match entry {
            Value::Section(e) if server_of(e, 0).is_some_and(|s| same(&s, server)) => Some(e),
            _ => None,
        });
        if let Some(entry) = known {
            set_text(entry, "LastPlayed", server.last_played.to_string());
            return Ok(());
        }
        if entries.len() >= MAX_SERVERS {
            bail!("the server list is full");
        }
        let address = format!("{}:{}", Ipv4Addr::from(server.ip), server.conn_port);
        let mut entry = Vec::new();
        for (key, text) in [
            ("name", address.clone()),
            ("address", address),
            ("LastPlayed", server.last_played.to_string()),
            ("appid", server.app_id.to_string()),
            ("accountid", "0".to_string()),
        ] {
            entry.push((key.to_string(), Value::Text(text)));
        }
        if server.query_port != server.conn_port && server.query_port != 0 {
            set_text(&mut entry, "queryport", server.query_port.to_string());
        }
        let next = entries
            .iter()
            .filter_map(|(k, _)| k.parse::<u32>().ok())
            .max()
            .map_or(1, |n| n.saturating_add(1));
        entries.push((next.to_string(), Value::Section(entry)));
        Ok(())
    }
}

#[cfg(test)]
mod tests;
