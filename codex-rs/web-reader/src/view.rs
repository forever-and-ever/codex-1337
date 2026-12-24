use crate::document::Document;
use crate::laws;
use crate::select::Lexical;
use crate::select::Query;
use crate::transfer::Acquisition;
use crate::transfer::Target;
use codex_utils_string::estimate_text_tokens;
use serde_json::Value;
use serde_json::json;
use std::collections::BTreeSet;
use std::collections::VecDeque;
use std::fmt::Write;
use url::Url;

const MAX_CACHE: usize = 32 << 20;
const MAX_VIEWS: usize = 64;
const MAX_PAGES: usize = 32;

#[derive(Default)]
pub struct Shelf {
    pages: VecDeque<Page>,
    serial: Option<u64>,
}

pub enum Opening {
    Local(Value),
    Review(Target),
}

struct Page {
    redirect: bool,
    id: u64,
    url: Url,
    status: u16,
    doc: Document,
    views: VecDeque<(Query, usize)>,
    first_view: usize,
}

enum Address {
    Start,
    Block(usize),
    Link(usize),
    View(usize),
}

fn cost(value: &Value) -> usize {
    estimate_text_tokens(&value.to_string())
}

fn location(raw: &str) -> String {
    if raw.len() <= 200 {
        raw.to_owned()
    } else {
        format!("{}…", &raw[..raw.floor_char_boundary(200)])
    }
}

fn lines(doc: &Document, positions: &BTreeSet<usize>) -> String {
    let mut last = None;
    let mut output = String::new();
    for &index in positions {
        if last.is_some_and(|n| n != index) {
            output.push_str("…\n");
        }
        let _ = writeln!(output, "b{}: {}", index + 1, doc.blocks[index].render());
        last = Some(index + 1);
    }
    output
}

fn same_page(a: &Url, b: &Url) -> bool {
    a.as_str().split('#').next() == b.as_str().split('#').next()
}

fn context(doc: &Document, index: usize, picks: &mut BTreeSet<usize>) {
    let block = &doc.blocks[index];
    picks.extend(block.heading);
    picks.extend(block.columns);
    if index > 0 && block.continued {
        picks.insert(index - 1);
    }
    for (i, next) in doc.blocks.iter().enumerate().skip(index + 1).take(3) {
        if !next.continued && (next.level.is_some() || i > index + 1 && block.level.is_none()) {
            break;
        }
        picks.insert(i);
    }
}

impl Page {
    fn jump(&mut self, url: &Url, query: &Query, budget: usize) -> Value {
        if let Some(i) = url.fragment().and_then(|s| self.doc.anchor(s)) {
            return self.render(Query::Sequence, i, budget);
        }
        if matches!(query, Query::Focus(_)) {
            return self.render(query.clone(), 0, budget);
        }
        json!({"page":format!("p{:x}",self.id),"url":location(url.as_str()),
            "notice":"Same page. Anchor not found; try find or focus."})
    }

    fn address(&self, id: u64, suffix: Option<&str>) -> Result<Address, &'static str> {
        let Some(suffix) = suffix else {
            return Ok(Address::Start);
        };
        let bad = "Use a returned block, link or next reference.";
        let (tag, ordinal) = suffix.split_at_checked(1).ok_or(bad)?;
        let ordinal = ordinal.parse::<usize>().map_err(|_| bad)?;
        let index = |len| laws::resolve(self.id, id, ordinal, len).ok_or(bad);
        match tag {
            "l" => Ok(Address::Link(index(self.doc.links.len())?)),
            "b" => Ok(Address::Block(index(self.doc.blocks.len())?)),
            "v" => Ok(Address::View(
                index(self.first_view + self.views.len())?
                    .checked_sub(self.first_view)
                    .ok_or("View expired. Repeat the local query.")?,
            )),
            _ => Err(bad),
        }
    }

    fn continuation(&mut self, query: Query, start: usize) -> String {
        if matches!(query, Query::Sequence) {
            return format!("p{:x}:b{}", self.id, start + 1);
        }
        if self.views.len() == MAX_VIEWS {
            self.views.pop_front();
            self.first_view += 1;
        }
        self.views.push_back((query, start));
        format!("p{:x}:v{}", self.id, self.first_view + self.views.len())
    }

    fn render(&mut self, query: Query, offset: usize, budget: usize) -> Value {
        let doc = &self.doc;
        let selected = query.select(doc, &Lexical);
        let page = format!("p{:x}", self.id);
        let mut card = json!({
            "page":page,"url":location(self.url.as_str()),"status":self.status,
            "blocks":doc.blocks.len(),"links":doc.links.len()
        });
        if !doc.title.is_empty() {
            card["title"] = json!(doc.title);
        }
        if doc.lossy {
            card["decoding_errors"] = json!(true);
        }
        if doc.truncated {
            card["truncated"] = json!(true);
        }
        if doc.shell {
            card["notice"] = json!("Little static text. JavaScript did not run.");
        }
        if let Some(n) = selected.matches {
            card["matches"] = json!(n);
            if n == 0 {
                card["notice"] = json!(match query {
                    Query::Find(_) => "No literal match. Case matters.",
                    _ => "No lexical match. Try fewer keywords or read the bare page ID.",
                });
            }
        }
        if matches!(query, Query::Overview) && selected.positions.len() != doc.blocks.len() {
            card["all"] = json!(page);
        }
        if self.redirect
            && let Some(link) = doc.links.first()
        {
            card["redirect"] = json!(location(link.as_str()));
        }
        // Reserve space for continuations, then check the complete serialized card.
        let mut left = budget.saturating_sub(cost(&card) + 64);
        let mut cursor = offset;
        let mut picks = BTreeSet::new();
        let len = selected.positions.len();
        while let Some(&index) = selected.positions.get(cursor) {
            let mut group = BTreeSet::from([index]);
            if selected.matches.is_some() {
                context(doc, index, &mut group);
            }
            group.retain(|i| !picks.contains(i));
            let price = cost(&json!(lines(doc, &group))) + group.len() * 4;
            let Some((next, rest)) = laws::advance(cursor, len, left, price) else {
                break;
            };
            cursor = next;
            left = rest;
            picks.extend(group);
        }
        if matches!(query, Query::Focus(_)) && cursor > offset {
            card["best"] = json!(
                selected.positions[offset..cursor]
                    .iter()
                    .take(4)
                    .map(|i| format!("b{}", i + 1))
                    .collect::<Vec<_>>()
            );
        }
        card["text"] = json!(lines(doc, &picks));
        // Blocks are individually bounded even when links are dense. Never skip a
        // result or return a nonadvancing cursor because its context didn't fit.
        if offset < len && (cursor == offset || cost(&card) + 32 > budget) {
            card = json!({"page":page,"status":self.status,"blocks":doc.blocks.len(),
                "text":lines(doc,&BTreeSet::from([selected.positions[offset]]))});
            if doc.truncated {
                card["truncated"] = json!(true);
            }
            let Some((next, _)) = laws::advance(offset, len, budget, cost(&card) + 32) else {
                return json!({"page":page,"error":"Block exceeds view budget."});
            };
            cursor = next;
        }
        if cursor < len {
            card["next"] = json!(self.continuation(query, cursor));
        }
        card
    }
}

impl Shelf {
    fn locate(&mut self, reference: &str) -> Result<(&mut Page, Address), &'static str> {
        let mut parts = reference.splitn(2, ':');
        let id = parts
            .next()
            .and_then(|p| p.strip_prefix('p'))
            .and_then(|n| u64::from_str_radix(n, 16).ok())
            .ok_or("Use a page ID, optionally followed by :bN, :lN or :vN.")?;
        let page = self
            .pages
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or("Unknown or expired page. No request sent.")?;
        let address = page.address(id, parts.next())?;
        Ok((page, address))
    }

    pub fn propose(
        &mut self,
        raw: &str,
        query: &Query,
        budget: usize,
    ) -> Result<Opening, &'static str> {
        let target = if raw.starts_with('p') {
            let (page, Address::Link(index)) = self.locate(raw)? else {
                return Err("Use a link ID, for example p12:l3.");
            };
            let link = page.doc.links[index].clone();
            if link.fragment().is_some() && same_page(&link, &page.url) {
                return Ok(Opening::Local(page.jump(&link, query, budget)));
            }
            Target {
                url: link.to_string(),
                source: format!("{raw} on {}", page.url.origin().ascii_serialization()),
            }
        } else {
            if raw.is_empty() || raw.len() > 2048 {
                return Err("Invalid URL length.");
            }
            Target {
                url: raw.to_owned(),
                source: "direct".to_owned(),
            }
        };
        if let Ok(link) = Url::parse(&target.url)
            && link.fragment().is_some()
            && let Some(page) = self
                .pages
                .iter_mut()
                .rev()
                .find(|p| same_page(&p.url, &link))
        {
            return Ok(Opening::Local(page.jump(&link, query, budget)));
        }
        Ok(Opening::Review(target))
    }

    pub fn read(&mut self, reference: &str, query: Query) -> Result<Value, &'static str> {
        let (page, address) = self.locate(reference)?;
        if !matches!(address, Address::Start) && !matches!(query, Query::Sequence) {
            return Err("Use the bare page ID with find or focus.");
        }
        let (query, start) = match address {
            Address::Start => (query, 0),
            Address::Block(i) => (query, i),
            Address::View(i) => page.views[i].clone(),
            Address::Link(i) => {
                let url = page.doc.links[i].clone();
                if same_page(&page.url, &url) && url.fragment().is_some() {
                    return Ok(page.jump(&url, &query, 2100));
                }
                return Ok(json!({"link":reference,"url":url.as_str()}));
            }
        };
        Ok(page.render(query, start, 2100))
    }

    pub fn add(
        &mut self,
        acquisition: Acquisition,
        query: Query,
        budget: usize,
    ) -> Result<Value, &'static str> {
        let Acquisition { url, header, body } = acquisition;
        let redirect = header.location.is_some();
        let doc = if let Some(location) = header.location {
            let mut doc = Document::parse(
                &url,
                "text/plain",
                "",
                "Redirect (not followed) [l1]".as_bytes(),
            )?;
            let target = url.join(&location).map_err(|_| "Unusable redirect.")?;
            if !matches!(target.scheme(), "http" | "https")
                || !target.username().is_empty()
                || target.password().is_some()
            {
                return Err("Unusable redirect.");
            }
            doc.links.push(target);
            doc
        } else {
            Document::parse(&url, &header.mime, &header.charset, &body)?
        };
        let id = self
            .serial
            .unwrap_or_else(|| (uuid::Uuid::new_v4().as_u128() >> 80) as u64);
        self.serial = Some(id.checked_add(1).ok_or("Session full.")?);
        let offset = url.fragment().and_then(|f| doc.anchor(f)).unwrap_or(0);
        let (query, offset) = match query {
            _ if redirect => (Query::Sequence, 0),
            Query::Sequence if offset == 0 => (Query::Overview, 0),
            Query::Focus(_) => (query, 0),
            _ => (query, offset),
        };
        let mut page = Page {
            redirect,
            id,
            url,
            status: header.status,
            doc,
            views: VecDeque::new(),
            first_view: 0,
        };
        let mut card = page.render(query, offset, budget);
        if card["matches"] == 0 && !redirect {
            card = page.render(Query::Overview, 0, budget);
            card["notice"] = json!("No lexical match; showing the start.");
        }
        let usage = |p: &Page| p.doc.retained_bytes() + MAX_VIEWS * 600;
        while !self.pages.is_empty()
            && (self.pages.len() >= MAX_PAGES
                || usage(&page) + self.pages.iter().map(usage).sum::<usize>() > MAX_CACHE)
        {
            self.pages.pop_front();
        }
        self.pages.push_back(page);
        Ok(card)
    }
}
