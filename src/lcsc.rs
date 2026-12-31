//! LCSC parts for PCB tabs, as JLCPCB's assembly service stocks them.
//!
//! The parts come from an offline list: the data files of yaqwsx/jlcparts
//! (<https://github.com/yaqwsx/jlcparts>, MIT), a public catalogue of what JLCPCB had in stock,
//! as gzipped files per category with a manifest of their SHA-256 sums. It is downloaded only
//! when the user asks (about 38 MB), checked file by file, and packed into one file in rCAD's
//! cache. No key is needed and nothing about the user's design is sent anywhere.
//!
//! The list has no reading date per part: stock and prices are as of the list's date at best.
//!
//! A list entry becomes a part through `digikey::Product`, so values and BOM fields are filled the
//! same way as from Digi-Key. Footprints are only set where the package names one land pattern
//! for sure; otherwise the part keeps its footprint and the caller is told.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::digikey::{self, Product};
use crate::kicad_libs::{Progress, Shared};
use crate::pcb::{Part, Pcb};

const BASE: &str = "https://yaqwsx.github.io/jlcparts/data";
pub const HOME: &str = "https://github.com/yaqwsx/jlcparts";
pub const CREDIT: &str = "Parts list from jlcparts by Jan Mrázek (MIT), with JLCPCB's catalogue data";
/// The size of the download and of the packed list, shown before downloading (measured on the
/// list of 22 December 2026).
pub const DOWNLOAD_MB: u32 = 38;
pub const DISK_MB: u32 = 45;
/// The manifest version this reads.
const VERSION: u64 = 4;
const FILE: &str = "parts.bin";
const MAGIC: &[u8; 8] = b"RCADLCS1";
/// Parts per compressed block of details.
const BLOCK: usize = 128;

// ---------------------------------------------------------------- numbers and links

/// The number of an LCSC part ("C25804", any case).
pub fn parse_number(s: &str) -> Option<u32> {
    let t = s.trim();
    let d = t.strip_prefix(['C', 'c'])?;
    if d.is_empty() || !d.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    d.parse().ok().filter(|n| *n > 0)
}

/// An LCSC number from what was typed or pasted: the number, or an lcsc.com or jlcpcb.com link.
pub fn number_in(text: &str) -> Option<u32> {
    parse_number(text).or_else(|| {
        let l = text.to_ascii_lowercase();
        if !(l.contains("lcsc.com/") || l.contains("jlcpcb.com/")) {
            return None;
        }
        let path = text.split(['?', '#']).next().unwrap_or(text);
        path.split(['/', '_', '.', '-']).rev().find_map(parse_number)
    })
}

/// A part's LCSC number: its "LCSC" field, else its MPN when that is an LCSC number.
pub fn number_of(part: &Part) -> Option<u32> {
    match part.fields.iter().find(|(k, _)| k.eq_ignore_ascii_case("LCSC")) {
        Some(f) => parse_number(&f.1),
        None => parse_number(&part.mpn),
    }
}

/// The part's page at JLCPCB, with its current stock.
pub fn page_url(n: u32) -> String {
    format!("https://jlcpcb.com/partdetail/C{n}")
}

// ---------------------------------------------------------------- entries

/// JLCPCB's part classes. Basic parts sit on the machines; for an extended part JLCPCB charges
/// a loading fee per order; preferred parts are extended ones without that fee in economic assembly.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Basic,
    Preferred,
    Extended,
}

impl Kind {
    pub const ALL: [Kind; 3] = [Kind::Basic, Kind::Preferred, Kind::Extended];
    pub fn label(self) -> &'static str {
        match self {
            Kind::Basic => "Basic",
            Kind::Preferred => "Preferred",
            Kind::Extended => "Extended",
        }
    }
    pub fn parse(s: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.label().eq_ignore_ascii_case(s))
    }
}

/// A part of the list.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub lcsc: u32,
    pub kind: Kind,
    /// Solder joints (0: unknown).
    pub joints: u32,
    /// Price breaks: from this quantity, USD each.
    pub prices: Vec<(u32, f64)>,
    /// Everything else, as the Digi-Key code takes it (`digikey` stays empty).
    pub product: Product,
}

impl Entry {
    pub fn number(&self) -> String {
        format!("C{}", self.lcsc)
    }
    pub fn stock(&self) -> u32 {
        self.product.stock.unwrap_or(0.0) as u32
    }
    fn param(&self, k: &str) -> &str {
        self.product.param(&[k]).unwrap_or("")
    }
}

// ---------------------------------------------------------------- the packed list

/// The end of the packed file: what is in it and where.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Footer {
    /// When jlcparts made the list (RFC 3339).
    created: String,
    count: usize,
    packages: Vec<String>,
    categories: Vec<String>,
    /// Offsets of the detail blocks, and the end of the last.
    blocks: Vec<u64>,
    index_len: u64,
}

#[derive(Clone, Copy, Debug)]
struct Row {
    lcsc: u32,
    stock: u32,
    package: u32,
    kind: Kind,
}

/// The list opened for searching: the search text of every part, in memory. Details (prices,
/// parameters, datasheet) are read from the file for the parts shown.
pub struct List {
    path: PathBuf,
    footer: Footer,
    rows: Vec<Row>,
    /// One line per part: MPN, manufacturer, `<package>`, then category and description words,
    /// in lower case, values as `value_key` writes them.
    text: String,
    /// Where each part's line starts, and the end.
    starts: Vec<u32>,
}

/// The folder of the downloaded list: `RCAD_LCSC_DIR`, else in rCAD's cache.
pub fn list_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("RCAD_LCSC_DIR") {
        return Some(PathBuf::from(d));
    }
    crate::kicad_libs::app_cache_dir().map(|d| d.join("lcsc"))
}

/// What is on disk: the list's date, number of parts and size, or None with no (readable) list.
#[derive(Clone, Debug, PartialEq)]
pub struct Status {
    pub date: String,
    pub parts: usize,
    pub bytes: u64,
}

pub fn status(dir: &Path) -> Option<Status> {
    let path = dir.join(FILE);
    let bytes = std::fs::metadata(&path).ok()?.len();
    let mut f = std::fs::File::open(&path).ok()?;
    let footer = read_footer(&mut f).ok()?;
    Some(Status { date: day(&footer.created), parts: footer.count, bytes })
}

/// Bytes of an unfinished download that the next one goes on from.
pub fn partial_bytes(dir: &Path) -> u64 {
    std::fs::read_dir(dir.join("partial")).into_iter().flatten().filter_map(|e| e.ok()).filter(|e| e.path().extension().is_none_or(|x| x != "tmp")).filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum()
}

/// Delete the list and any unfinished download.
pub fn delete(dir: &Path) -> Result<(), String> {
    for (p, is_dir) in [(dir.join("partial"), true), (dir.join(FILE), false)] {
        let r = if is_dir { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) };
        match r {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(format!("{}: {e}", p.display())),
            _ => {}
        }
    }
    let _ = std::fs::remove_dir(dir);
    Ok(())
}

/// "2026-12-22T02:20:09+00:00" → "2026-12-22".
fn day(created: &str) -> String {
    created.split('T').next().unwrap_or(created).to_string()
}

fn read_footer(f: &mut std::fs::File) -> Result<Footer, String> {
    let bad = |_| "the LCSC parts list is damaged: download it again".to_string();
    let mut head = [0u8; 8];
    f.read_exact(&mut head).map_err(bad)?;
    let end = f.seek(SeekFrom::End(0)).map_err(bad)?;
    let mut tail = [0u8; 12];
    if &head != MAGIC || end < 20 {
        return Err("the LCSC parts list is from another rCAD version or damaged: download it again".into());
    }
    f.seek(SeekFrom::End(-12)).map_err(bad)?;
    f.read_exact(&mut tail).map_err(bad)?;
    let n = u32::from_le_bytes(tail[..4].try_into().unwrap()) as u64;
    if &tail[4..] != MAGIC || n + 20 > end {
        return Err("the LCSC parts list is damaged: download it again".into());
    }
    f.seek(SeekFrom::Start(end - 12 - n)).map_err(bad)?;
    let mut b = vec![0u8; n as usize];
    f.read_exact(&mut b).map_err(bad)?;
    let foot: Footer = serde_json::from_slice(&b).map_err(|_| "the LCSC parts list is damaged: download it again".to_string())?;
    let blocks_ok = foot.blocks.len() == foot.count.div_ceil(BLOCK) + 1 && foot.blocks.windows(2).all(|w| w[0] <= w[1]);
    if !blocks_ok || foot.blocks.last().copied().unwrap_or(0) + foot.index_len + n + 12 != end {
        return Err("the LCSC parts list is damaged: download it again".into());
    }
    Ok(foot)
}

fn gunzip(b: &[u8], limit: u64) -> Result<Vec<u8>, String> {
    let mut out = vec![];
    flate2::read::GzDecoder::new(b).take(limit).read_to_end(&mut out).map_err(|e| e.to_string())?;
    if out.len() as u64 == limit {
        return Err("unexpectedly large".into());
    }
    Ok(out)
}

fn gzip(b: &[u8]) -> Vec<u8> {
    let mut z = flate2::write::GzEncoder::new(vec![], flate2::Compression::default());
    z.write_all(b).and_then(|_| z.finish()).unwrap_or_default()
}

impl List {
    pub fn open(dir: &Path) -> Result<List, String> {
        let path = dir.join(FILE);
        if !path.is_file() {
            return Err("the LCSC parts list isn't downloaded".into());
        }
        let damaged = |e: String| format!("the LCSC parts list is damaged ({e}): download it again");
        let mut f = std::fs::File::open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let footer = read_footer(&mut f)?;
        let mut z = vec![0u8; footer.index_len as usize];
        f.seek(SeekFrom::Start(*footer.blocks.last().unwrap_or(&0))).and_then(|_| f.read_exact(&mut z)).map_err(|e| damaged(e.to_string()))?;
        let mut b = gunzip(&z, 1 << 30).map_err(damaged)?;
        let fixed = footer.count * 13;
        if b.len() < fixed {
            return Err(damaged("short index".into()));
        }
        let text = String::from_utf8(b.split_off(fixed)).map_err(|e| damaged(e.to_string()))?;
        let u = |k: usize| u32::from_le_bytes(b[k..k + 4].try_into().unwrap());
        let rows: Vec<Row> = (0..footer.count)
            .map(|i| i * 13)
            .map(|k| Row { lcsc: u(k), stock: u(k + 4), package: u(k + 8), kind: Kind::ALL[(b[k + 12] as usize).min(2)] })
            .collect();
        let mut starts = Vec::with_capacity(rows.len() + 1);
        starts.push(0);
        starts.extend(text.bytes().enumerate().filter(|(_, c)| *c == b'\n').map(|(i, _)| i as u32 + 1));
        if starts.len() != rows.len() + 1 || rows.iter().any(|r| r.package as usize >= footer.packages.len()) {
            return Err(damaged("index doesn't match".into()));
        }
        Ok(List { path, footer, rows, text, starts })
    }

    /// The day the list was made.
    pub fn date(&self) -> String {
        day(&self.footer.created)
    }

    fn line(&self, i: usize) -> &str {
        &self.text[self.starts[i] as usize..self.starts[i + 1] as usize - 1]
    }

    /// The part with this LCSC number.
    pub fn get(&self, n: u32) -> Result<Option<Entry>, String> {
        match self.rows.iter().position(|r| r.lcsc == n) {
            Some(i) => Ok(self.entries(&[i])?.pop()),
            None => Ok(None),
        }
    }

    /// The details of rows, from the file.
    fn entries(&self, rows: &[usize]) -> Result<Vec<Entry>, String> {
        let mut f = std::fs::File::open(&self.path).map_err(|e| format!("{}: {e}", self.path.display()))?;
        let mut blocks: HashMap<usize, Vec<Value>> = HashMap::new();
        let mut out = vec![];
        for &i in rows {
            let k = i / BLOCK;
            if !blocks.contains_key(&k) {
                let (a, b) = (self.footer.blocks[k], self.footer.blocks[k + 1]);
                let mut z = vec![0u8; (b - a) as usize];
                let v = f
                    .seek(SeekFrom::Start(a))
                    .and_then(|_| f.read_exact(&mut z))
                    .map_err(|e| e.to_string())
                    .and_then(|_| gunzip(&z, 64 << 20))
                    .and_then(|t| serde_json::from_slice::<Vec<Value>>(&t).map_err(|e| e.to_string()))
                    // also when another rCAD replaced the file since this one opened it
                    .map_err(|e| format!("the LCSC parts list can't be read ({e}): open the search again, or download the list again"))?;
                blocks.insert(k, v);
            }
            let v = &blocks[&k].get(i % BLOCK).ok_or("the LCSC parts list was replaced: search again")?;
            let r = &self.rows[i];
            if v["n"].as_u64() != Some(r.lcsc as u64) {
                return Err("the LCSC parts list was replaced: search again".into());
            }
            let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
            let prices: Vec<(u32, f64)> =
                v["c"].as_array().into_iter().flatten().filter_map(|p| Some((p[0].as_u64()? as u32, p[1].as_f64()?))).collect();
            let params = v["a"].as_array().into_iter().flatten().filter_map(|p| Some((p[0].as_str()?.to_string(), p[1].as_str()?.to_string()))).collect();
            out.push(Entry {
                lcsc: r.lcsc,
                kind: r.kind,
                joints: v["j"].as_u64().unwrap_or(0) as u32,
                product: Product {
                    mpn: s("p"),
                    manufacturer: s("m"),
                    description: s("d"),
                    datasheet: s("s"),
                    url: page_url(r.lcsc),
                    category: self.footer.categories.get(v["g"].as_u64().unwrap_or(0) as usize).cloned().unwrap_or_default(),
                    package: self.footer.packages[r.package as usize].clone(),
                    stock: Some(r.stock as f64),
                    price: prices.first().map(|p| p.1),
                    params,
                    ..Default::default()
                },
                prices,
            });
        }
        Ok(out)
    }
}

// ---------------------------------------------------------------- values as text

/// A number with a unit or prefix ("10kΩ", "4k7", "0.1uF", "±1%", "1/4W", "3V3") as a value and
/// its unit's letter (None: not said).
fn value(token: &str) -> Option<(f64, Option<char>)> {
    let t = token.trim_start_matches(['±', '+']);
    let digits = |s: &str| s.bytes().take_while(|b| b.is_ascii_digit() || *b == b'.').count();
    let n = digits(t);
    if n == 0 {
        return None;
    }
    let mut v: f64 = t[..n].parse().ok()?;
    let mut rest = &t[n..];
    if let Some(d) = rest.strip_prefix('/') {
        // 1/4W
        let k = digits(d);
        let q: f64 = d[..k].parse().ok().filter(|q| *q > 0.0)?;
        return d[k..].eq_ignore_ascii_case("w").then_some((v / q, Some('w')));
    }
    if rest == "%" {
        return Some((v, Some('%')));
    }
    // 4k7, 4R7, 2n2, 3V3: the letter stands for the decimal point
    let inner;
    let c = rest.chars().next()?;
    let after = &rest[c.len_utf8()..];
    let k = digits(after);
    if k > 0 {
        // two digits after it at most (0R005 has three): 2N7002 is a part number
        if !"RrkKMmuUµμnNpPVv".contains(c) || k > (if matches!(c, 'R' | 'r') { 3 } else { 2 }) || t[..n].contains('.') || after[..k].contains('.') {
            return None;
        }
        v = format!("{}.{}", &t[..n], &after[..k]).parse().ok()?;
        inner = format!("{c}{}", &after[k..]);
        rest = &inner;
    }
    let unit = |s: &str| -> Option<Option<char>> {
        Some(match s.to_lowercase().as_str() {
            "" => None,
            // lower-case omega, also of the ohm sign
            "ω" | "ohm" | "ohms" | "r" => Some('o'),
            "f" => Some('f'),
            "h" => Some('h'),
            "v" => Some('v'),
            "a" => Some('a'),
            "w" => Some('w'),
            "hz" => Some('z'),
            _ => return None,
        })
    };
    if let Some(Some(u)) = unit(rest) {
        return Some((v, Some(u)));
    }
    let c = rest.chars().next()?;
    let u = unit(&rest[c.len_utf8()..])?;
    let m = match c {
        'p' | 'P' => 1e-12,
        'n' | 'N' => 1e-9,
        'u' | 'U' | 'µ' | 'μ' => 1e-6,
        // typed in the wrong case: there are no megawatt parts and no millihertz ones
        'm' if u == Some('z') => 1e6,
        'M' if matches!(u, Some('w' | 'a' | 'v' | 'f' | 'h')) => 1e-3,
        'm' => 1e-3,
        'k' | 'K' => 1e3,
        'M' => 1e6,
        'G' | 'g' => 1e9,
        _ => return None,
    };
    Some((v * m, u))
}

/// A value as the search text has it: `=` and four digits, then the unit's letter: 10kΩ and
/// 10000Ω are both "=1e4o".
fn value_key((v, u): (f64, Option<char>)) -> String {
    let r: f64 = format!("{v:.3e}").parse().unwrap_or(v);
    format!("={r:e}{}", u.map(String::from).unwrap_or_default())
}

fn is_chip_size(w: &str) -> bool {
    matches!(w, "01005" | "0201" | "0402" | "0603" | "0805" | "1008" | "1206" | "1210" | "1806" | "1812" | "2010" | "2220" | "2512")
}

/// A line of search text for a part.
fn search_line(mpn: &str, manufacturer: &str, package: &str, category: &str, description: &str) -> String {
    let mut s = format!("{}\t{}\t<{}>\t{}", mpn.to_lowercase(), manufacturer.to_lowercase(), package.to_lowercase(), category.to_lowercase());
    for w in description.split_whitespace() {
        // the package has its own place
        if w == package {
            continue;
        }
        for x in w.split(['@', '~', '(', ')', ';', ',']).filter(|x| !x.is_empty()) {
            s.push(' ');
            match value(x) {
                Some(v) => s.push_str(&value_key(v)),
                None => s.push_str(&x.to_lowercase()),
            }
        }
    }
    s.push(' ');
    s.replace(['\n', '\r'], " ")
}

// ---------------------------------------------------------------- searching

#[derive(Clone, Debug, PartialEq)]
pub struct Query {
    /// An LCSC number or link, an MPN, or words and values ("100nF 50V X7R 0603").
    pub text: String,
    /// Which of `Kind::ALL` to show.
    pub kinds: [bool; 3],
    /// Text the package name contains.
    pub package: String,
    pub min_stock: u32,
}

impl Default for Query {
    fn default() -> Self {
        Query { text: String::new(), kinds: [true; 3], package: String::new(), min_stock: 1 }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Found {
    pub total: usize,
    pub entries: Vec<Entry>,
    /// Something the user should know about how it was found.
    pub note: String,
}

/// One thing a line must contain.
enum Term {
    Text(String),
    /// `=1e4`, any unit; or a part number that starts with the text as typed (4N35, 1N60).
    Value(String, String),
}

impl Term {
    fn matches(&self, line: &str) -> bool {
        match self {
            Term::Text(t) => line.contains(t.as_str()),
            Term::Value(t, raw) => line.starts_with(raw.as_str()) || line.match_indices(t.as_str()).any(|(k, _)| line.as_bytes().get(k + t.len()).is_some_and(|c| c.is_ascii_alphabetic())),
        }
    }
}

/// The words of a search, "100 nF" as one.
fn words(text: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for w in text.split_whitespace().map(|w| w.trim_matches(',')).filter(|w| !w.is_empty()) {
        if let Some(last) = out.last_mut() {
            let number = !is_chip_size(last) && last.bytes().all(|b| b.is_ascii_digit() || b == b'.');
            let joined = format!("{last}{w}");
            if number && !w.starts_with(|c: char| c.is_ascii_digit()) && value(&joined).is_some() {
                *last = joined;
                continue;
            }
        }
        out.push(w.to_string());
    }
    out
}

impl List {
    pub fn search(&self, q: &Query, limit: usize) -> Result<Found, String> {
        if let Some(n) = number_in(&q.text) {
            // a number names one part, whatever the filters say
            let e = self.get(n)?;
            let note = if e.is_none() { format!("C{n} is not in the list of {}: out of stock then, or one of the parts it leaves out. See {}", self.date(), page_url(n)) } else { String::new() };
            return Ok(Found { total: e.is_some() as usize, entries: e.into_iter().collect(), note });
        }
        let w = words(&q.text);
        if w.is_empty() && q.package.trim().is_empty() {
            return Ok(Found::default());
        }
        let has_values = w.iter().any(|x| is_chip_size(x) || value(x).is_some());
        let terms = |strict: bool| -> Vec<Term> {
            w.iter()
                .map(|x| match value(x) {
                    _ if strict && is_chip_size(x) => Term::Text(format!("<{x}>")),
                    Some((_, None)) if strict => Term::Value(value_key(value(x).unwrap()), x.to_lowercase()),
                    Some(v) if strict => Term::Text(format!("{} ", value_key(v))),
                    _ => Term::Text(x.to_lowercase()),
                })
                .collect()
        };
        let first = w.first().map(|x| x.to_lowercase()).unwrap_or_default();
        let mut note = String::new();
        let mut hits = self.scan(q, &terms(true), &first);
        if hits.is_empty() && has_values {
            // "2N7002K" reads like nothing else, but "1N5" could be a value: try it as plain text
            hits = self.scan(q, &terms(false), &first);
            if !hits.is_empty() {
                note = "No part has exactly these values; these have the words in their numbers or descriptions".into();
            }
        }
        let total = hits.len();
        hits.sort_unstable();
        let rows: Vec<usize> = hits.iter().take(limit).map(|h| h.4).collect();
        Ok(Found { total, entries: self.entries(&rows)?, note })
    }

    /// The rows matching, with their sort keys: part numbers that start with the first word
    /// first, then basic before preferred before extended, the exact number, the most stock.
    fn scan(&self, q: &Query, terms: &[Term], first: &str) -> Vec<(bool, Kind, bool, std::cmp::Reverse<u32>, usize)> {
        let pkg = q.package.trim().to_lowercase();
        let pkg_ok: Vec<bool> = self
            .footer
            .packages
            .iter()
            .map(|p| {
                let p = p.to_lowercase();
                // "0603" is not "0603x4", and "SOT-23" not "SOT-23-6"
                pkg.is_empty() || p == pkg || (!is_chip_size(&pkg) && p.starts_with(&pkg) && !p[pkg.len()..].starts_with(|c: char| c == '-' || c.is_alphanumeric()))
            })
            .collect();
        // nothing by that exact name: any package containing it
        let pkg_ok = if pkg_ok.iter().any(|x| *x) { pkg_ok } else { self.footer.packages.iter().map(|p| p.to_lowercase().contains(&pkg)).collect() };
        let n = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(1, 8);
        let chunk = self.rows.len().div_ceil(n).max(1);
        let look = |from: usize, rows: &[Row]| {
            let mut out = vec![];
            for (k, r) in rows.iter().enumerate() {
                if !q.kinds[r.kind as usize] || r.stock < q.min_stock || !pkg_ok[r.package as usize] {
                    continue;
                }
                let line = self.line(from + k);
                if terms.iter().all(|t| t.matches(line)) {
                    let begins = !first.is_empty() && line.starts_with(first);
                    let exact = begins && line.as_bytes().get(first.len()) == Some(&b'\t');
                    out.push((!begins, r.kind, !exact, std::cmp::Reverse(r.stock), from + k));
                }
            }
            out
        };
        std::thread::scope(|s| {
            let jobs: Vec<_> = self.rows.chunks(chunk).enumerate().map(|(c, rows)| s.spawn({ let look = &look; move || look(c * chunk, rows) })).collect();
            jobs.into_iter().flat_map(|j| j.join().unwrap_or_default()).collect()
        })
    }
}

// ---------------------------------------------------------------- downloading

/// A running download.
#[derive(Clone)]
pub struct Job {
    pub progress: Shared,
    pub cancel: Arc<AtomicBool>,
}

fn set(p: &Shared, stage: String, done: f32) {
    if let Ok(mut g) = p.lock() {
        g.stage = stage;
        g.done = done;
    }
}

/// Download the list on a worker thread.
pub fn start(dir: PathBuf) -> Job {
    let job = Job { progress: Arc::new(Mutex::new(Progress::default())), cancel: Arc::default() };
    let j = job.clone();
    std::thread::spawn(move || {
        let r = download(BASE, &dir, &j.progress, &j.cancel);
        if let Ok(mut g) = j.progress.lock() {
            g.finished = true;
            g.done = 1.0;
            g.error = r.err();
        }
    });
    job
}

/// `download` from the real place, waiting for it (agent tools).
pub fn download_now(dir: &Path) -> Result<(), String> {
    download(BASE, dir, &Shared::default(), &AtomicBool::new(false))
}

const CANCELLED: &str = "Download stopped; start it again to go on from there";

fn get(http: &ureq::Agent, url: &str, limit: u64, cancel: &AtomicBool) -> Result<Vec<u8>, String> {
    let r = http.get(url).call().map_err(|e| match e {
        ureq::Error::Status(c, _) => format!("{url}: HTTP {c}"),
        ureq::Error::Transport(t) => format!("couldn't reach the parts list: {t}"),
    })?;
    let mut rd = r.into_reader().take(limit);
    let mut out = vec![];
    let mut buf = vec![0u8; 1 << 16];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(CANCELLED.into());
        }
        match rd.read(&mut buf).map_err(|e| format!("the download of {url} broke off: {e}"))? {
            0 => break,
            n => out.extend_from_slice(&buf[..n]),
        }
    }
    if out.len() as u64 == limit {
        return Err(format!("{url} is unexpectedly large"));
    }
    Ok(out)
}

fn file_name_ok(n: &str) -> bool {
    !n.starts_with('.') && n.len() < 200 && n.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// Download the list from `base` into `dir`: each file is checked against the manifest's SHA-256
/// and kept in `dir/partial` until all are there, so a stopped download goes on where it was.
/// Then they are packed into one file, which replaces an older one in one step.
fn download(base: &str, dir: &Path, p: &Shared, cancel: &AtomicBool) -> Result<(), String> {
    let part = dir.join("partial");
    std::fs::create_dir_all(&part).map_err(|e| format!("{}: {e}", part.display()))?;
    let http = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(20))
        .timeout(Duration::from_secs(300))
        .max_idle_connections_per_host(6)
        .try_proxy_from_env(true)
        .user_agent("rCAD (LCSC part search)")
        .build();
    set(p, "Reading the list's contents".into(), 0.0);
    let man: Value = serde_json::from_slice(&get(&http, &format!("{base}/manifest.json"), 64 << 20, cancel)?).map_err(|e| format!("the parts list's manifest is not readable: {e}"))?;
    if man["version"].as_u64() != Some(VERSION) {
        return Err(format!("the parts list now has format version {}, and this rCAD reads version {VERSION}: update rCAD", man["version"]));
    }
    // the files: the attribute table and each category's parts
    let mut names: Vec<String> = vec![man["attributesLut"].as_str().unwrap_or("").to_string()];
    let mut seen = HashSet::new();
    for c in man["categories"].as_array().into_iter().flatten() {
        for f in c["browseShards"].as_array().into_iter().flatten().filter_map(|f| f.as_str()) {
            if seen.insert(f) {
                names.push(f.to_string());
            }
        }
    }
    let sum_of = |n: &str| man["files"][n]["sha256"].as_str().unwrap_or("").to_ascii_lowercase();
    if names.len() < 2 || names.iter().any(|n| !file_name_ok(n) || sum_of(n).len() != 64) {
        return Err("the parts list's manifest is not as expected: update rCAD".into());
    }
    let weight = |n: &str| man["files"][n]["componentCount"].as_u64().unwrap_or(0) as usize + 500;
    let whole: usize = names.iter().map(|n| weight(n)).sum();
    let (next, done) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let failed: Mutex<Option<String>> = Mutex::new(None);
    let fetch = |n: &str| -> Result<(), String> {
        let (path, want) = (part.join(n), sum_of(n));
        if std::fs::read(&path).is_ok_and(|b| crate::remote::sha256_hex(&b) == want) {
            return Ok(());
        }
        let mut last = String::new();
        for wait in [0u64, 1, 4] {
            for _ in 0..wait * 10 {
                if cancel.load(Ordering::Relaxed) {
                    return Err(CANCELLED.into());
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            match get(&http, &format!("{base}/{n}"), 64 << 20, cancel) {
                Ok(b) if crate::remote::sha256_hex(&b) == want => {
                    let tmp = part.join(format!("{n}.{}.tmp", std::process::id()));
                    return std::fs::write(&tmp, &b).and_then(|_| std::fs::rename(&tmp, &path)).map_err(|e| format!("{}: {e}", path.display()));
                }
                Ok(_) => last = format!("{n} doesn't match its checksum (the list may just have been updated): start the download again"),
                Err(e) if e == CANCELLED => return Err(e),
                Err(e) => last = e,
            }
        }
        Err(last)
    };
    std::thread::scope(|s| {
        for _ in 0..6 {
            s.spawn(|| {
                while let Some(n) = names.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if failed.lock().is_ok_and(|f| f.is_some()) {
                        return;
                    }
                    match fetch(n) {
                        Ok(()) => {
                            let d = done.fetch_add(weight(n), Ordering::Relaxed) + weight(n);
                            let f = d as f32 / whole as f32;
                            set(p, format!("Downloading: {:.0} of about {DOWNLOAD_MB} MB", f * DOWNLOAD_MB as f32), 0.85 * f);
                        }
                        Err(e) => {
                            if let Ok(mut f) = failed.lock() {
                                f.get_or_insert(e);
                            }
                        }
                    }
                }
            });
        }
    });
    if let Some(e) = failed.into_inner().ok().flatten() {
        return Err(e);
    }
    // in `partial`, so that a crash while packing leaves nothing behind for good
    let tmp = part.join(format!("{FILE}.{}.tmp", std::process::id()));
    let r = pack(&man, &names, &part, &tmp, p, cancel).and_then(|_| std::fs::rename(&tmp, dir.join(FILE)).map_err(|e| format!("{}: {e}", dir.join(FILE).display())));
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
        return r;
    }
    let _ = std::fs::remove_dir_all(&part);
    Ok(())
}

/// jlcparts' package names with their Chinese words in English.
fn package_name(p: &str) -> String {
    let mut s = p.to_string();
    for (zh, en) in [("弯插", "TH right angle"), ("直插", "TH"), ("插件", "TH"), ("贴片", "SMD"), ("螺栓安装", "bolt mount"), ("螺栓", "bolt"), ("卧贴", "horizontal"), ("立贴", "vertical"), ("交错脚", "staggered"), ("，", ","), ("（", "("), ("）", ")")] {
        s = s.replace(zh, en);
    }
    clean(&s)
}

fn clean(s: &str) -> String {
    s.replace('、', ", ").split_whitespace().collect::<Vec<_>>().join(" ")
}

/// "4.7k", "62.5m", "100n": four digits and a prefix.
fn si(v: f64) -> String {
    let r: f64 = format!("{v:.3e}").parse().unwrap_or(v);
    let a = r.abs();
    let (m, p) = [(1e9, "G"), (1e6, "M"), (1e3, "k"), (1.0, ""), (1e-3, "m"), (1e-6, "u"), (1e-9, "n"), (1e-12, "p")].into_iter().find(|(m, _)| a >= *m * 0.99999).unwrap_or((1.0, ""));
    let s = format!("{:.4}", r / m);
    format!("{}{p}", s.trim_end_matches('0').trim_end_matches('.'))
}

/// An attribute of jlcparts' table as (name, text), under the name `digikey` looks for. None
/// for one without a value.
fn attribute(v: &Value) -> Option<(String, String)> {
    let name = v[0].as_str()?;
    let name = match name {
        "Rated Voltage" => "Voltage - Rated",
        "Power" => "Power (Watts)",
        "Rated Current" => "Current Rating (Amps)",
        "Supply Voltage" => "Voltage - Supply",
        "Output Current" => "Current - Output",
        "Illumination Color" => "Color",
        n => n,
    };
    let vals = v[1]["values"].as_object()?;
    let one = |x: &Value| -> Option<String> {
        let unit = x[1].as_str().unwrap_or("");
        let Some(n) = x[0].as_f64() else {
            return x[0].as_str().map(clean).filter(|s| !s.is_empty() && s != "NaN");
        };
        let plain = |n: f64| si_plain(n);
        Some(match unit {
            "resistance" => format!("{}Ω", si(n)),
            "capacitance" => format!("{}F", si(n)),
            "inductance" => format!("{}H", si(n)),
            "voltage" => format!("{}V", si(n)),
            "current" => format!("{}A", si(n)),
            "power" => format!("{}W", si(n)),
            "frequency" => format!("{}Hz", si(n)),
            "time" => format!("{}s", si(n)),
            "charge" => format!("{}C", si(n)),
            "energy" => format!("{}J", si(n)),
            "length" => format!("{}mm", plain(n * 1e3)),
            "temperature" => format!("{}°C", plain(n)),
            "kelvin" => format!("{}K", plain(n)),
            "percentage" => format!("{}%", plain(n)),
            "ppm" => format!("{}ppm", plain(n)),
            "temperature_coefficient" => format!("{}ppm/°C", plain(n)),
            "decibel" => format!("{}dB", plain(n)),
            "angle" => format!("{}°", plain(n)),
            _ => plain(n),
        })
    };
    let get = |k: &str| vals.get(k).and_then(one);
    // "-1% ~ 1%" is ±1%
    let fmt = v[1]["format"].as_str()?;
    if let [(ka, a), (kb, b)] = vals.iter().collect::<Vec<_>>()[..] {
        let (lo, hi) = if ka.ends_with("min") { (a, b) } else { (b, a) };
        if (ka.ends_with("min") && kb.ends_with("max")) || (ka.ends_with("max") && kb.ends_with("min")) {
            if let (Some(l), Some(h)) = (lo[0].as_f64(), hi[0].as_f64()) {
                if l == -h && h > 0.0 {
                    return Some((name.into(), format!("±{}", one(hi)?)));
                }
            }
        }
    }
    let mut out = String::new();
    let mut rest = fmt;
    while let Some(k) = rest.find("${") {
        let e = k + rest[k..].find('}')?;
        out.push_str(&rest[..k]);
        out.push_str(&get(&rest[k + 2..e])?);
        rest = &rest[e + 1..];
    }
    out.push_str(rest);
    Some((name.into(), out)).filter(|x| !x.1.trim().is_empty())
}

fn si_plain(n: f64) -> String {
    let s = format!("{n:.4}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Pack the downloaded files into `out`.
fn pack(man: &Value, names: &[String], part: &Path, out: &Path, p: &Shared, cancel: &AtomicBool) -> Result<(), String> {
    let read = |n: &str| -> Result<Vec<u8>, String> {
        let b = std::fs::read(part.join(n)).map_err(|e| format!("{n}: {e}"))?;
        gunzip(&b, 1 << 30).map_err(|e| format!("{n}: {e}"))
    };
    set(p, "Packing the parts list".into(), 0.86);
    let lut: Vec<Value> = serde_json::from_slice(&read(&names[0])?).map_err(|e| format!("{}: {e}", names[0]))?;
    let kind_of = |v: &Value| v[1]["values"].as_object().and_then(|m| m.values().next()).and_then(|x| Kind::parse(x[0].as_str()?));
    // class, package and manufacturer have places of their own; "Status" is Active for all
    let kinds: HashMap<usize, Kind> = lut.iter().enumerate().filter(|(_, v)| v[0] == "Basic/Extended").filter_map(|(i, v)| Some((i, kind_of(v)?))).collect();
    let attrs: Vec<Option<(String, String)>> = lut.iter().map(|v| if v[0] == "Basic/Extended" || v[0] == "Status" { None } else { attribute(v) }).collect();
    drop(lut);
    let mut categories: Vec<String> = vec![String::new()];
    let mut cat_ix: HashMap<u64, usize> = HashMap::new();
    for c in man["categories"].as_array().into_iter().flatten() {
        cat_ix.insert(c["id"].as_u64().unwrap_or(0), categories.len());
        categories.push(clean(&format!("{} / {}", c["category"].as_str().unwrap_or(""), c["subcategory"].as_str().unwrap_or(""))));
    }
    let err = |e: std::io::Error| format!("{}: {e}", out.display());
    let mut f = std::io::BufWriter::new(std::fs::File::create(out).map_err(err)?);
    f.write_all(MAGIC).map_err(err)?;
    let mut at = MAGIC.len() as u64;
    let mut foot = Footer { created: man["created"].as_str().unwrap_or("").to_string(), blocks: vec![at], ..Default::default() };
    let mut packages: HashMap<String, u32> = HashMap::new();
    let mut fixed: Vec<u8> = vec![];
    let mut text = String::new();
    let mut block: Vec<Value> = vec![];
    let mut seen: HashSet<u32> = HashSet::new();
    let mut flush = |block: &mut Vec<Value>, blocks: &mut Vec<u64>| -> Result<(), String> {
        if !block.is_empty() {
            let z = gzip(&serde_json::to_vec(&block).unwrap_or_default());
            f.write_all(&z).map_err(err)?;
            at += z.len() as u64;
            blocks.push(at);
            block.clear();
        }
        Ok(())
    };
    for (k, n) in names.iter().enumerate().skip(1) {
        if cancel.load(Ordering::Relaxed) {
            return Err(CANCELLED.into());
        }
        set(p, "Packing the parts list".into(), 0.86 + 0.13 * k as f32 / names.len() as f32);
        let b = read(n)?;
        let mut lines = b.split(|c| *c == b'\n').filter(|l| !l.is_empty());
        let schema: Value = lines.next().and_then(|l| serde_json::from_slice(l).ok()).unwrap_or(Value::Null);
        let col = |k: &str| schema[k].as_u64().map(|x| x as usize).ok_or_else(|| format!("{n} has no {k} column: update rCAD"));
        let (c_n, c_mpn, c_j, c_d, c_s, c_p, c_a, c_q, c_g) =
            (col("lcsc")?, col("mfr")?, col("joints")?, col("description")?, col("datasheet")?, col("price")?, col("attributes")?, col("stock")?, col("subcategory")?);
        for l in lines {
            let r: Value = serde_json::from_slice(l).map_err(|e| format!("{n}: {e}"))?;
            let s = |c: usize| r[c].as_str().map(clean).unwrap_or_default();
            let Some(num) = parse_number(&s(c_n)) else { continue };
            if !seen.insert(num) {
                continue;
            }
            let ids: Vec<usize> = r[c_a].as_array().into_iter().flatten().filter_map(|x| x.as_u64()).map(|x| x as usize).collect();
            let mut params: Vec<&(String, String)> = ids.iter().filter_map(|i| attrs.get(*i)?.as_ref()).collect();
            let kind = ids.iter().find_map(|i| kinds.get(i)).copied().unwrap_or(Kind::Extended);
            let mut take = |k: &str| params.iter().position(|a| a.0 == k).map(|i| params.remove(i).1.clone()).unwrap_or_default();
            let (raw_pkg, manufacturer) = (take("Package"), take("Manufacturer"));
            let package = package_name(&raw_pkg);
            // the description ends with "… 0402 Chip Resistor - Surface Mount ROHS"
            let desc = s(c_d);
            let desc = desc.strip_suffix(" ROHS").unwrap_or(&desc).replace(&raw_pkg, &package).replace('℃', "°C");
            let cat = cat_ix.get(&r[c_g].as_u64().unwrap_or(0)).copied().unwrap_or(0);
            let mpn = s(c_mpn);
            text.push_str(&search_line(&mpn, &manufacturer, &package, &categories[cat], &desc));
            text.push('\n');
            let np = packages.len() as u32;
            let pi = *packages.entry(package).or_insert(np);
            for x in [num, r[c_q].as_u64().unwrap_or(0).min(u32::MAX as u64) as u32, pi] {
                fixed.extend_from_slice(&x.to_le_bytes());
            }
            fixed.push(kind as u8);
            let mut breaks: Vec<Value> = vec![];
            for b in r[c_p].as_array().into_iter().flatten() {
                // breaks that change nothing are left out
                if breaks.last().is_none_or(|x| x[1] != b["price"]) {
                    breaks.push(json!([b["qFrom"], b["price"]]));
                }
            }
            block.push(json!({"n": num, "p": mpn, "m": manufacturer, "j": r[c_j], "d": desc, "s": s(c_s), "c": breaks, "a": params, "g": cat}));
            foot.count += 1;
            if block.len() == BLOCK {
                flush(&mut block, &mut foot.blocks)?;
            }
        }
    }
    flush(&mut block, &mut foot.blocks)?;
    if foot.count == 0 || text.len() > u32::MAX as usize {
        return Err("the parts list has no parts: try again later".into());
    }
    let mut v: Vec<(String, u32)> = packages.into_iter().collect();
    v.sort_by_key(|x| x.1);
    foot.packages = v.into_iter().map(|x| x.0).collect();
    foot.categories = categories;
    fixed.extend_from_slice(text.as_bytes());
    let z = gzip(&fixed);
    foot.index_len = z.len() as u64;
    let foot = serde_json::to_vec(&foot).map_err(|e| e.to_string())?;
    f.write_all(&z).map_err(err)?;
    f.write_all(&foot).map_err(err)?;
    f.write_all(&(foot.len() as u32).to_le_bytes()).map_err(err)?;
    f.write_all(MAGIC).map_err(err)?;
    f.flush().map_err(err)?;
    f.get_ref().sync_all().map_err(err)
}

// ---------------------------------------------------------------- entries as parts

/// The library symbol an entry is drawn with. Its category decides, not its description: "Over
/// current protection, synchronous rectifier" is a regulator, not a diode.
pub fn symbol_for(e: &Entry) -> &'static str {
    let cat = e.product.category.to_ascii_uppercase();
    let polarity = e.param("Type");
    let s = digikey::symbol_for(&Product { category: e.product.category.clone(), description: format!("{polarity} {}", e.param("Transistor Type")), ..Default::default() });
    let two = matches!(s, "R" | "C" | "CP" | "L" | "LED" | "D");
    let multi = |k: &str| e.param(k).to_ascii_uppercase();
    let number = multi("Number");
    // resistor networks, bridges, dual transistors: several devices in one package
    if (two && e.joints > 2 && !(s == "D" && e.joints == 3)) || cat.contains("NETWORK") || cat.contains("ARRAY") || cat.contains("BRIDGE") || cat.contains("COMMON MODE") {
        return "U";
    }
    if s.starts_with("Q_") && (number.starts_with('2') || number.contains(" + ") || (number.contains('N') && number.contains("P-CH"))) {
        return "U";
    }
    if cat.contains("OSCILLATORS / ") || cat.contains("OSCILLATORS AND RESONATORS / ") {
        // "Crystals, Oscillators and Resonators / Crystal Oscillators" has a supply pin
        let sub = cat.rsplit(" / ").next().unwrap_or("");
        return if sub.contains("OSCILLATOR") || e.joints > 2 { "U" } else { "Y" };
    }
    s
}

/// Where a footprint comes from.
#[derive(Clone, Debug, PartialEq)]
pub enum Land {
    /// One of rCAD's own footprints.
    Own(String),
    /// A footprint of the KiCad libraries ("Lib:Name").
    Kicad(&'static str),
    KicadHeader(String),
}

impl Land {
    pub fn key(&self) -> &str {
        match self {
            Land::Own(s) | Land::KicadHeader(s) => s,
            Land::Kicad(s) => s,
        }
    }
    /// The name it has on a part.
    pub fn name(&self) -> &str {
        self.key().split_once(':').map(|x| x.1).unwrap_or(self.key())
    }
}

/// LCSC's package name as Digi-Key would write it, where both mean the same land pattern.
fn digikey_package(e: &Entry, symbol: &str) -> Option<String> {
    let p = e.product.package.as_str();
    let up = p.to_ascii_uppercase();
    if matches!(p, "0402" | "0603" | "0805" | "1206") {
        return Some(p.into());
    }
    match up.as_str() {
        "SOT-23" | "SOT-23-3" | "SOT-23-3L" | "SOT-23(TO-236)" => return Some("SOT-23-3".into()),
        "SOT-23-5" | "SOT-23-5L" => return Some("SOT-23-5".into()),
        "SOT-223" | "SOT-223-3" | "SOT-223-3L" | "SOT-223-4" => return Some("SOT-223".into()),
        "SOD-123" => return Some("SOD-123".into()),
        "DO-41" => return Some("DO-41".into()),
        "TO-92" | "TO-92-3" => return Some("TO-92".into()),
        "TO-220" | "TO-220-3" | "TO-220AB" => return Some("TO-220".into()),
        "HC-49S" | "HC-49U" | "HC-49US" => return Some("HC-49".into()),
        _ => {}
    }
    // the plain name only: "SOIC-8-208mil" and "SOIC-16-300mil" are wider, and LCSC's "SOP-8" is
    // used for more than one body width
    if let Some((fam, n)) = up.split_once('-') {
        let known = match fam {
            "SOIC" => matches!(n, "8" | "14" | "16"),
            "TSSOP" => matches!(n, "8" | "14" | "16" | "20"),
            // DIP-28 and up come 7.62 and 15.24 mm wide
            "DIP" | "PDIP" => matches!(n, "8" | "14" | "16" | "20"),
            _ => false,
        };
        if known && e.joints == n.parse().unwrap_or(0) {
            return Some(format!("{n}-{fam}"));
        }
    }
    let size = |s: &str| -> Option<(f64, f64)> {
        let (d, l) = s.strip_prefix("TH,D")?.strip_suffix("mm")?.split_once("xL")?;
        Some((d.parse().ok()?, l.parse().ok()?))
    };
    match (symbol, size(p)) {
        ("CP", Some((d, _))) if d == 5.0 || d == 8.0 => Some("Radial, Can".into()),
        // a quarter watt resistor's body
        ("R", Some((d, l))) if (2.2..=2.5).contains(&d) && (6.0..=6.8).contains(&l) => Some("Axial".into()),
        ("LED", None) if p == "TH,D=5mm" => Some("Radial 5mm".into()),
        _ => None,
    }
}

/// The footprint of an entry's package with this symbol, or None when the package doesn't name
/// one for sure.
pub fn footprint_for(e: &Entry, symbol: &str) -> Option<Land> {
    let p = e.product.package.as_str();
    let two = matches!(symbol, "R" | "C" | "CP" | "L" | "LED" | "D" | "Y");
    if two && e.joints > 2 {
        return None;
    }
    if symbol == "J" {
        // straight 2.54 mm pin and socket headers: "2x5P", with a joint per pin
        let c = &e.product.category;
        if !(c.ends_with("Pin Headers") || c.ends_with("Female Headers")) || e.param("Pitch") != "2.54mm" || p != "TH,P=2.54mm" {
            return None;
        }
        let (r, n) = e.param("Pin Structure").strip_suffix('P')?.split_once('x')?;
        let (r, n): (u32, u32) = (r.parse().ok()?, n.parse().ok()?);
        if !(1..=2).contains(&r) || n > 40 || r * n != e.joints || (r == 2 && e.param("Row Spacing") != "2.54mm") {
            return None;
        }
        let own = format!("PinHeader_{r}x{n:02}");
        return Some(if crate::pcb_lib::is_builtin_footprint(&own) { Land::Own(own) } else { Land::KicadHeader(format!("Connector_PinHeader_2.54mm:PinHeader_{r}x{n:02}_P2.54mm_Vertical")) });
    }
    if let Some(package) = digikey_package(e, symbol) {
        let mut params = vec![];
        if let Some(d) = p.strip_prefix("TH,D").and_then(|x| x.split('x').next()) {
            params.push(("Size / Dimension".to_string(), format!("Dia ({d}mm)")));
        }
        let own = digikey::footprint_for(&Product { package, params, ..Default::default() }, symbol);
        // a lead count that isn't the footprint's is another package under the same name (a TO-220
        // with five leads); SOT-223's tab is counted or not
        let pads = own.as_ref().and_then(|f| crate::pcb_lib::footprint(f)).map(|f| f.pin_numbers().len() as u32).unwrap_or(0);
        if own.is_some() && (two || e.joints == pads || (pads == 4 && e.joints == 3)) {
            return own.map(Land::Own);
        }
    }
    let q = symbol.starts_with("Q_");
    let up = p.to_ascii_uppercase();
    // "SMA(DO-214AC)", "DO-214AC(SMA)"
    let diode: Vec<&str> = up.split(['(', ')']).filter(|x| !x.is_empty()).collect();
    let is = |names: &[&str]| !diode.is_empty() && diode.iter().all(|d| names.contains(d));
    Some(Land::Kicad(match (symbol, up.as_str()) {
        ("R", "0201") => "Resistor_SMD:R_0201_0603Metric",
        ("R", "1210") => "Resistor_SMD:R_1210_3225Metric",
        ("R", "2010") => "Resistor_SMD:R_2010_5025Metric",
        ("R", "2512") => "Resistor_SMD:R_2512_6332Metric",
        ("C", "0201") => "Capacitor_SMD:C_0201_0603Metric",
        ("C", "1210") => "Capacitor_SMD:C_1210_3225Metric",
        ("C", "1812") => "Capacitor_SMD:C_1812_4532Metric",
        ("C", "2220") => "Capacitor_SMD:C_2220_5750Metric",
        ("L", "0402") => "Inductor_SMD:L_0402_1005Metric",
        ("L", "0603") => "Inductor_SMD:L_0603_1608Metric",
        ("L", "1210") => "Inductor_SMD:L_1210_3225Metric",
        // KiCad's diodes have the cathode on pad 1, as the symbol does
        ("D", _) if is(&["SMA", "DO-214AC"]) => "Diode_SMD:D_SMA",
        ("D", _) if is(&["SMB", "DO-214AA"]) => "Diode_SMD:D_SMB",
        ("D", _) if is(&["SMC", "DO-214AB"]) => "Diode_SMD:D_SMC",
        ("D", "SOD-323") => "Diode_SMD:D_SOD-323",
        ("D", "SOD-523") => "Diode_SMD:D_SOD-523",
        (_, "SOT-323" | "SC-70-3") if q && e.joints == 3 => "Package_TO_SOT_SMD:SOT-323_SC-70",
        ("U", "SOT-353" | "SC-70-5") if e.joints == 5 => "Package_TO_SOT_SMD:SOT-353_SC-70-5",
        ("U", "SOT-363" | "SC-70-6") if e.joints == 6 => "Package_TO_SOT_SMD:SOT-363_SC-70-6",
        ("U", "SOT-23-6" | "SOT-23-6L") if e.joints == 6 => "Package_TO_SOT_SMD:SOT-23-6",
        ("U", "LQFP-48(7X7)") if e.joints == 48 => "Package_QFP:LQFP-48_7x7mm_P0.5mm",
        ("U", "LQFP-64(10X10)") if e.joints == 64 => "Package_QFP:LQFP-64_10x10mm_P0.5mm",
        ("U", "LQFP-100(14X14)") if e.joints == 100 => "Package_QFP:LQFP-100_14x14mm_P0.5mm",
        ("U", "LQFP-144(20X20)") if e.joints == 144 => "Package_QFP:LQFP-144_20x20mm_P0.5mm",
        _ => return None,
    }))
}

/// The value an entry gets on the schematic.
pub fn value_for(e: &Entry, symbol: &str) -> String {
    if symbol == "R" && e.param("Resistance") == "0Ω" {
        return "0".into();
    }
    digikey::value_for(&e.product, symbol)
}

/// What `use_on` did.
#[derive(Clone, Debug, Default)]
pub struct Used {
    pub changed: Vec<String>,
    /// Why the footprint was not set (empty: it was, or it was right already).
    pub footprint_note: String,
}

/// Fill part `i` from an entry: MPN, manufacturer, description, datasheet, package, BOM fields
/// and LCSC number, and (when `retype`) its value and footprint. The footprint stays as it is
/// when the package has no sure match, and `footprint_note` says so.
pub fn use_on(pcb: &mut Pcb, i: usize, e: &Entry, retype: bool) -> Used {
    let mut out = Used::default();
    let Some(part) = pcb.parts.get_mut(i) else { return out };
    // another part's Digi-Key number would order that one
    if !part.digikey.is_empty() && !part.mpn.eq_ignore_ascii_case(&e.product.mpn) {
        part.digikey.clear();
        out.changed.push("digikey".into());
    }
    // the number first: `apply` keeps one it finds in the MPN box as this field
    let n = e.number();
    match part.fields.iter_mut().find(|(k, _)| k.eq_ignore_ascii_case("LCSC")) {
        Some(f) if f.1 == n => {}
        Some(f) => {
            f.1 = n;
            out.changed.push("LCSC".into());
        }
        None => {
            part.fields.push(("LCSC".into(), n));
            out.changed.push("LCSC".into());
        }
    }
    out.changed.extend(digikey::apply(part, &e.product, false));
    if !retype {
        return out;
    }
    let v = value_for(e, &part.symbol);
    if part.value != v {
        part.value = v;
        out.changed.push("value".into());
    }
    let (had, symbol) = (part.footprint.clone(), part.symbol.clone());
    let keeps = |why: String| format!("{why}: it still has {had}, which nobody has checked against this part. Pick the footprint from the datasheet");
    match footprint_for(e, &symbol) {
        Some(l) if l.name() == had => {}
        Some(Land::Own(f)) => {
            part.footprint = f;
            out.changed.push("footprint".into());
        }
        Some(l) => match crate::kicad_libs::set_footprint(pcb, i, l.key()) {
            Ok(_) => out.changed.push("footprint".into()),
            Err(why) => out.footprint_note = keeps(format!("Package {} fits KiCad's {}, but {why}", e.product.package, l.key())),
        },
        None => {
            let maybe = if e.product.package.eq_ignore_ascii_case(&format!("SOP-{}", e.joints)) { " (often SOIC, but it comes in more than one width)" } else { "" };
            out.footprint_note = keeps(format!("No sure footprint for package {:?}{maybe} with symbol {symbol}", e.product.package));
        }
    }
    out
}

/// Add a new part from an entry at `sch`, with this symbol or the category's.
pub fn add_part(pcb: &mut Pcb, e: &Entry, symbol: Option<&str>, sch: [f64; 2]) -> Result<(usize, Used), String> {
    let i = pcb.add_part(symbol.unwrap_or(symbol_for(e)), None, None, sch)?;
    let used = place_from(pcb, i, e);
    Ok((i, used))
}

/// Fill a part just placed.
pub fn place_from(pcb: &mut Pcb, i: usize, e: &Entry) -> Used {
    let used = use_on(pcb, i, e, true);
    let part = &mut pcb.parts[i];
    part.pin_names = crate::pcb_lib::default_pin_names(&part.symbol, &part.value);
    let at = pcb.free_spot(&pcb.parts[i]);
    pcb.parts[i].at = at;
    used
}

/// What the agent tools show of an entry.
pub fn entry_json(e: &Entry) -> Value {
    let sym = symbol_for(e);
    let p = &e.product;
    json!({
        "lcsc": e.number(), "mpn": p.mpn, "manufacturer": p.manufacturer, "description": p.description, "category": p.category,
        "class": e.kind, "package": p.package, "joints": e.joints, "stock": e.stock(),
        "prices_usd": e.prices.iter().map(|(q, v)| json!([q, v])).collect::<Vec<_>>(),
        "datasheet": p.datasheet, "url": p.url, "symbol": sym, "value": value_for(e, sym),
        "footprint": footprint_for(e, sym).map(|l| l.key().to_string()),
        "parameters": p.params.iter().map(|(k, v)| json!([k, v])).collect::<Vec<_>>(),
    })
}

/// Said wherever stock and prices are shown.
pub fn as_of(date: &str) -> String {
    format!("Stock and prices are from the parts list of {date}; some were read weeks or months before that")
}

// ---------------------------------------------------------------- checking a board

/// A group of parts with the same LCSC number (or none), for a JLCPCB order.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct CheckRow {
    pub refs: Vec<String>,
    /// Empty: no LCSC number.
    pub lcsc: String,
    pub mpn: String,
    #[serde(rename = "class")]
    pub kind: Option<Kind>,
    /// Needed for the boards asked for, without JLCPCB's spares.
    pub needed: u32,
    pub stock: Option<u32>,
    /// What stands in the way of an order.
    pub problems: Vec<String>,
    /// Worth a look.
    pub notes: Vec<String>,
}

/// Compare the active variant's parts with the list: without an LCSC number, not in the list,
/// too few in stock, extended, or a number that belongs to another MPN or package.
pub fn check(pcb: &Pcb, list: &List, boards: u32) -> Result<Vec<CheckRow>, String> {
    let mut p = pcb.as_variant(&pcb.variant);
    p.parts.retain(|x| !x.dnp);
    let mut groups: BTreeMap<Option<u32>, Vec<&Part>> = BTreeMap::new();
    for part in &p.parts {
        groups.entry(number_of(part)).or_default().push(part);
    }
    let mut out = vec![];
    for (n, mut parts) in groups {
        parts.sort_by(|a, b| crate::pcb::natural(&a.reference, &b.reference));
        let refs = |v: &[&Part]| v.iter().map(|x| x.reference.clone()).collect::<Vec<_>>();
        let needed = parts.len() as u32 * boards.max(1);
        let mut row = CheckRow { refs: refs(&parts), lcsc: String::new(), mpn: String::new(), kind: None, needed, stock: None, problems: vec![], notes: vec![] };
        let Some(n) = n else {
            for x in &parts {
                let field = x.fields.iter().find(|(k, v)| k.eq_ignore_ascii_case("LCSC") && !v.trim().is_empty());
                let what = field.map(|f| format!("{:?} is not an LCSC number", f.1)).unwrap_or_else(|| "no LCSC number: JLCPCB can't place it".into());
                out.push(CheckRow { refs: refs(&[x]), mpn: x.mpn.clone(), needed: boards.max(1), problems: vec![what], ..row.clone() });
            }
            continue;
        };
        row.lcsc = format!("C{n}");
        let Some(e) = list.get(n)? else {
            row.mpn = parts[0].mpn.clone();
            row.problems.push(format!("not in the list of {}: out of stock then, or one of the parts the list leaves out. Look at {}", list.date(), page_url(n)));
            out.push(row);
            continue;
        };
        row.mpn = e.product.mpn.clone();
        row.kind = Some(e.kind);
        row.stock = Some(e.stock());
        if e.stock() < needed {
            row.problems.push(format!("{} in stock, {needed} needed", e.stock()));
        }
        match e.kind {
            Kind::Extended => row.notes.push("extended: JLCPCB charges a loading fee for it".into()),
            Kind::Preferred => row.notes.push("preferred extended: no loading fee in economic assembly".into()),
            Kind::Basic => {}
        }
        for x in &parts {
            if !x.mpn.is_empty() && parse_number(&x.mpn).is_none() && !x.mpn.eq_ignore_ascii_case(&e.product.mpn) {
                row.problems.push(format!("{}'s MPN is {}, but C{n} is {}", x.reference, x.mpn, e.product.mpn));
            }
            let pkg = &e.product.package;
            match footprint_for(&e, &x.symbol) {
                Some(l) if l.name() == x.footprint || l.name().split('_').take(2).eq(x.footprint.split('_').take(2)) => {}
                Some(l) => row.problems.push(format!("{}'s footprint is {}, but C{n} comes as {pkg} ({})", x.reference, x.footprint, l.name())),
                None => row.notes.push(format!("check {}'s footprint {} against package {pkg}", x.reference, x.footprint)),
            }
        }
        out.push(row);
    }
    // problems first, then extended parts
    out.sort_by(|a, b| {
        let k = |r: &CheckRow| (r.problems.is_empty(), std::cmp::Reverse(r.kind));
        k(a).cmp(&k(b)).then_with(|| crate::pcb::natural(&a.refs[0], &b.refs[0]))
    });
    Ok(out)
}

/// One line about a check: "12 parts: 1 without an LCSC number, 2 extended …".
pub fn check_summary(rows: &[CheckRow]) -> String {
    let refs = |f: &dyn Fn(&CheckRow) -> bool| rows.iter().filter(|r| f(r)).map(|r| r.refs.len()).sum::<usize>();
    let bad = refs(&|r| !r.problems.is_empty());
    let ext = rows.iter().filter(|r| r.kind == Some(Kind::Extended)).count();
    let mut s = format!("{} parts, {} without an LCSC number", refs(&|_| true), refs(&|r| r.lcsc.is_empty()));
    s += &if bad == 0 { ", no problems found".to_string() } else { format!(", {bad} with a problem") };
    s += &format!(", {ext} extended part type{}", if ext == 1 { "" } else { "s" });
    s
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A made-up list in jlcparts' format: its files by name.
    fn sample_files(created: &str) -> Vec<(String, Vec<u8>)> {
        let id = |v: &str| json!({"format": "${identifier}", "primary": "identifier", "values": {"identifier": [v, "identifier"]}});
        let num = |v: f64, unit: &str| json!({"format": "${x}", "primary": "x", "values": {"x": [v, unit]}});
        let class = |v: &str| json!({"format": "${catalog class 1}", "primary": "catalog class 1", "values": {"catalog class 1": [v, "identifier"]}});
        let lut = json!([
            ["Basic/Extended", class("Basic")],                                      // 0
            ["Basic/Extended", class("Preferred")],                                  // 1
            ["Basic/Extended", class("Extended")],                                   // 2
            ["Package", id("0402")],                                                 // 3
            ["Package", id("0603")],                                                 // 4
            ["Package", id("SOT-23")],                                               // 5
            ["Package", id("SOP-8")],                                                // 6
            ["Package", id("插件,P=2.54mm")],                                        // 7
            ["Manufacturer", id("Acme")],                                            // 8
            ["Resistance", num(10000.0, "resistance")],                              // 9
            ["Resistance", num(10500.0, "resistance")],                              // 10
            ["Capacitance", num(1.0000000000000001e-7, "capacitance")],              // 11
            ["Rated Voltage", num(50.0, "voltage")],                                 // 12
            ["Tolerance", {"format": "${tolerance min} ~ ${tolerance max}", "primary": "tolerance min", "values": {"tolerance max": [1.0, "percentage"], "tolerance min": [-1.0, "percentage"]}}], // 13
            ["Power", num(0.0625, "power")],                                         // 14
            ["Type", id("N-Channel")],                                               // 15
            ["Number", id("1 N-channel")],                                           // 16
            ["Status", {"format": "${default}", "primary": "default", "values": {"default": ["Active", "string"]}}], // 17
            ["Pitch", num(0.00254, "length")],                                       // 18
            ["Pin Structure", id("1x04P")],                                          // 19
            ["Operating Temperature", num(f64::NAN, "temperature")],                 // 20
            ["Resistance", num(0.0, "resistance")],                                  // 21
            ["Package", id("LQFP-48(7x7)")]                                          // 22
        ]);
        let schema = json!({"lcsc":0,"mfr":1,"joints":2,"description":3,"datasheet":4,"price":5,"img":6,"url":7,"attributes":8,"stock":9,"subcategory":10});
        let price = json!([{"qFrom":1,"qTo":99,"price":0.001},{"qFrom":100,"qTo":999,"price":0.001},{"qFrom":1000,"qTo":null,"price":0.0005}]);
        let row = |n: &str, mpn: &str, j: u32, d: &str, a: &[usize], stock: u32, cat: u32| json!([n, mpn, j, d, "https://example.com/ds.pdf", price, null, null, a, stock, cat]).to_string();
        let shard = |rows: Vec<String>| gzip(format!("{schema}\n{}\n", rows.join("\n")).as_bytes());
        let passives = shard(vec![
            row("C1001", "AR0402-10K-1", 2, "10kΩ 62.5mW ±1% 0402 Chip Resistor - Surface Mount ROHS", &[2, 3, 8, 9, 13, 14, 17], 900000, 1),
            row("C1002", "BR0402F103", 2, "10kΩ 62.5mW ±1% 0402 Chip Resistor - Surface Mount ROHS", &[0, 3, 8, 9, 13, 14, 17, 20], 5000, 1),
            row("C1003", "AR0402-10K5-1", 2, "10.5kΩ 62.5mW ±1% 0402 Chip Resistor - Surface Mount ROHS", &[2, 3, 8, 10, 13, 17], 700, 1),
            row("C1004", "CC0603X104", 2, "100nF 50V X7R ±10% 0603 Multilayer Ceramic Capacitors MLCC - SMD/SMT ROHS", &[1, 4, 8, 11, 12, 17], 80000, 2),
            row("C1005", "AR0603-0R", 2, "0Ω 0603 Chip Resistor - Surface Mount ROHS", &[0, 4, 8, 21, 17], 40, 1),
        ]);
        let parts = shard(vec![
            row("C2001", "2N7002", 3, "1 N-channel 60V SOT-23 MOSFETs ROHS", &[2, 5, 8, 15, 16, 17], 42000, 3),
            row("C2002", "LM358X", 8, "Synchronous rectifier motor SOP-8 Operational Amplifiers ROHS", &[2, 6, 8, 17], 12, 4),
            row("C2003", "HDR-1x4", 4, "1x04P 2.54mm 插件,P=2.54mm Pin Headers ROHS", &[2, 7, 8, 17, 18, 19], 300, 5),
            row("C2004", "MCU48", 48, "72MHz LQFP-48(7x7) Microcontroller Units ROHS", &[2, 22, 8, 17], 900, 6),
        ]);
        let mut files = vec![("attributes-lut.json.gz".to_string(), gzip(lut.to_string().replace("null,\"temperature\"", "\"NaN\",\"temperature\"").as_bytes())), ("browse-a-001.jsonl.gz".into(), passives), ("browse-b-001.jsonl.gz".into(), parts)];
        let cat = |id: u32, c: &str, s: &str, f: &str| json!({"id": id, "category": c, "subcategory": s, "browseShards": [f], "shards": []});
        let sums: serde_json::Map<String, Value> = files.iter().map(|(n, b)| (n.clone(), json!({"name": n, "sha256": crate::remote::sha256_hex(b), "componentCount": 5}))).collect();
        let man = json!({"version": 4, "created": created, "attributesLut": "attributes-lut.json.gz", "files": sums, "categories": [
            cat(1, "Resistors", "Chip Resistor - Surface Mount", "browse-a-001.jsonl.gz"),
            cat(2, "Capacitors", "Multilayer Ceramic Capacitors MLCC - SMD/SMT", "browse-a-001.jsonl.gz"),
            cat(3, "Transistors and Thyristors", "MOSFETs", "browse-b-001.jsonl.gz"),
            cat(4, "Amplifiers and Comparators", "Operational Amplifiers", "browse-b-001.jsonl.gz"),
            cat(5, "Connectors", "Pin Headers", "browse-b-001.jsonl.gz"),
            cat(6, "Embedded Processors and Controllers", "Microcontroller Units (MCUs/MPUs/SOCs)", "browse-b-001.jsonl.gz")
        ]});
        files.push(("manifest.json".into(), man.to_string().into_bytes()));
        files
    }

    type Served = Arc<Mutex<(HashMap<String, Vec<u8>>, Vec<String>)>>;

    /// A web server on this computer with these files; it notes what is asked for.
    fn serve(files: Vec<(String, Vec<u8>)>) -> (String, Served) {
        use std::io::{BufRead, BufReader};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        let s: Served = Arc::new(Mutex::new((files.into_iter().collect(), vec![])));
        let t = s.clone();
        std::thread::spawn(move || {
            for c in l.incoming().flatten() {
                let t = t.clone();
                std::thread::spawn(move || {
                    let mut c = c;
                    let mut r = BufReader::new(c.try_clone().unwrap());
                    let mut head = String::new();
                    while r.read_line(&mut head).is_ok_and(|n| n > 2) {}
                    let name = head.split_whitespace().nth(1).unwrap_or("/").trim_start_matches('/').to_string();
                    let body = {
                        let mut g = t.lock().unwrap();
                        g.1.push(name.clone());
                        g.0.get(&name).cloned()
                    };
                    let (code, body) = body.map(|b| ("200 OK", b)).unwrap_or(("404 Not Found", vec![]));
                    let _ = c.write_all(format!("HTTP/1.1 {code}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).as_bytes());
                    let _ = c.write_all(&body);
                });
            }
        });
        (url, s)
    }

    struct Tmp(PathBuf);
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn tmp(name: &str) -> Tmp {
        let d = std::env::temp_dir().join(format!("rcad-lcsc-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        Tmp(d)
    }

    /// The made-up list, unpacked in `dir`.
    pub(crate) fn sample(dir: &Path) -> List {
        let (url, _) = serve(sample_files("2026-12-22T02:20:09+00:00"));
        download(&url, dir, &Shared::default(), &AtomicBool::new(false)).unwrap();
        List::open(dir).unwrap()
    }

    fn found(l: &List, text: &str) -> Vec<String> {
        l.search(&Query { text: text.into(), ..Default::default() }, 50).unwrap().entries.iter().map(|e| e.number()).collect()
    }

    #[test]
    fn values_are_read_as_typed() {
        let k = |s: &str| value(s).map(value_key).unwrap_or_default();
        for (a, b) in [("10k", "=1e4"), ("4k7", "=4.7e3"), ("4.7kΩ", "=4.7e3o"), ("4700ohm", "=4.7e3o"), ("4R7", "=4.7e0o"), ("0.1uF", "=1e-7f"), ("100nF", "=1e-7f"), ("100NF", "=1e-7f"), ("±1%", "=1e0%"), ("1/4W", "=2.5e-1w"), ("250mW", "=2.5e-1w"), ("3V3", "=3.3e0v"), ("0R005", "=5e-3o"), ("2n2", "=2.2e-9"), ("16mhz", "=1.6e7z"), ("10MΩ", "=1e7o"), ("5mΩ", "=5e-3o")] {
            assert_eq!(k(a), b, "{a}");
        }
        for t in ["0603", "2N7002", "1N4148", "6N137", "X7R", "SOT-23", "100", "", "1/0W", "10kk", "1x4"] {
            assert_eq!(value(t), None, "{t}");
        }
        assert_eq!(words("100 nF 0603 X7R, 50 V"), ["100nF", "0603", "X7R", "50V"]);
    }

    #[test]
    fn numbers_and_links() {
        assert_eq!(number_in(" c25804 "), Some(25804));
        assert_eq!(number_in("https://jlcpcb.com/partdetail/C25804"), Some(25804));
        assert_eq!(number_in("https://jlcpcb.com/partdetail/26547-0603WAF1002T5E/C25804"), Some(25804));
        assert_eq!(number_in("https://www.lcsc.com/product-detail/Resistors_UNI-ROYAL_C25804.html?s_z=n_1"), Some(25804));
        for t in ["C", "CC0603", "C1x", "https://example.com/C25804", "C99999999999"] {
            assert_eq!(number_in(t), None, "{t}");
        }
    }

    #[test]
    fn search_by_number_mpn_and_values() {
        let d = tmp("search");
        let l = sample(&d.0);
        assert_eq!((l.date().as_str(), l.rows.len()), ("2026-12-22", 9));
        assert_eq!(found(&l, "C2001"), ["C2001"]);
        assert_eq!(found(&l, "2n7002"), ["C2001"]);
        // basic before a better stocked extended part; 10.5k is not 10k though its number has "10K"
        assert_eq!(found(&l, "10k 0402 1%"), ["C1002", "C1001"]);
        assert_eq!(found(&l, "10 kohm resistor"), ["C1002", "C1001"]);
        assert_eq!(found(&l, "0.1uF 50V X7R 0603"), ["C1004"]);
        assert_eq!(found(&l, "100n 0402"), Vec::<String>::new());
        // a part number that reads like a value is still found
        let f = l.search(&Query { text: "10K5".into(), ..Default::default() }, 5).unwrap();
        assert_eq!((f.entries[0].lcsc, f.note.is_empty()), (1003, true));
        assert_eq!(found(&l, "2N70"), ["C2001"]);
        let f = l.search(&Query { text: "10K 100n".into(), ..Default::default() }, 5).unwrap();
        assert_eq!((f.total, f.note.as_str()), (0, ""));
        let f = l.search(&Query { text: "0R".into(), package: "0603".into(), ..Default::default() }, 5).unwrap();
        assert_eq!(f.entries[0].lcsc, 1005);
        // filters
        let q = |kinds, package: &str, min_stock| l.search(&Query { text: "10k".into(), kinds, package: package.into(), min_stock }, 5).unwrap().total;
        assert_eq!((q([true; 3], "", 1), q([true, false, false], "", 1), q([true; 3], "0603", 1), q([true; 3], "0402", 6000)), (2, 1, 0, 1));
        assert!(l.search(&Query { text: "C77".into(), ..Default::default() }, 5).unwrap().note.contains("not in the list"));
        assert_eq!(l.search(&Query::default(), 5).unwrap().total, 0);
    }

    #[test]
    fn details_come_back_whole() {
        let d = tmp("details");
        let e = sample(&d.0).get(1002).unwrap().unwrap();
        assert_eq!((e.kind, e.joints, e.stock()), (Kind::Basic, 2, 5000));
        // a break at the same price is no break
        assert_eq!(e.prices, [(1, 0.001), (1000, 0.0005)]);
        let p = &e.product;
        assert_eq!((p.mpn.as_str(), p.manufacturer.as_str(), p.package.as_str(), p.datasheet.as_str()), ("BR0402F103", "Acme", "0402", "https://example.com/ds.pdf"));
        assert_eq!(p.description, "10kΩ 62.5mW ±1% 0402 Chip Resistor - Surface Mount");
        assert_eq!(p.params, [("Resistance".to_string(), "10kΩ".to_string()), ("Tolerance".into(), "±1%".into()), ("Power (Watts)".into(), "62.5mW".into())]);
    }

    #[test]
    fn entries_fill_parts() {
        let d = tmp("fill");
        let l = sample(&d.0);
        let get = |n| l.get(n).unwrap().unwrap();
        let mut p = crate::pcb::tests::led_board();
        let r = p.parts.iter().position(|x| x.symbol == "R").unwrap();
        p.parts[r].digikey = "311-330CRCT-ND".into();
        let u = use_on(&mut p, r, &get(1002), true);
        let x = &p.parts[r];
        assert_eq!((x.value.as_str(), x.footprint.as_str(), x.mpn.as_str(), x.manufacturer.as_str(), x.package.as_str()), ("10k", "R_0402", "BR0402F103", "Acme", "0402"));
        assert_eq!((x.digikey.as_str(), u.footprint_note.as_str()), ("", ""));
        assert_eq!(x.fields.iter().filter(|f| f.0 == "LCSC").map(|f| f.1.as_str()).collect::<Vec<_>>(), ["C1002"]);
        assert!(x.fields.contains(&("Tolerance".into(), "±1%".into())));
        assert!(crate::pcb_export::bom_csv(&p).contains("C1002"));
        // again: nothing to change
        assert!(use_on(&mut p, r, &get(1002), true).changed.is_empty());
        // a number typed into the MPN box is not kept beside the new one
        p.parts[r].mpn = "C17630".into();
        use_on(&mut p, r, &get(1005), true);
        assert_eq!((number_of(&p.parts[r]), p.parts[r].value.as_str(), p.parts[r].footprint.as_str()), (Some(1005), "0", "R_0603"));

        let (i, u) = add_part(&mut p, &get(2001), None, [0.0, 0.0]).unwrap();
        assert_eq!((p.parts[i].symbol.as_str(), p.parts[i].value.as_str(), p.parts[i].footprint.as_str(), u.footprint_note.as_str()), ("Q_NMOS", "2N7002", "SOT-23", ""));
        // an op-amp whose description says "rectifier" and "motor"; SOP-8 names no one body width
        let (i, u) = add_part(&mut p, &get(2002), None, [0.0, 0.0]).unwrap();
        assert_eq!(p.parts[i].symbol, "U");
        assert!(u.footprint_note.contains("SOP-8") && u.footprint_note.contains("nobody has checked"), "{}", u.footprint_note);
        let e = get(2003);
        assert_eq!((symbol_for(&e), e.product.package.as_str(), footprint_for(&e, "J")), ("J", "TH,P=2.54mm", Some(Land::Own("PinHeader_1x04".into()))));
    }

    #[test]
    fn packages_that_name_no_footprint() {
        let mk = |pkg: &str, joints: u32, cat: &str| Entry { lcsc: 1, kind: Kind::Extended, joints, prices: vec![], product: Product { package: pkg.into(), category: cat.into(), mpn: "X".into(), ..Default::default() } };
        let fp = |pkg: &str, joints: u32, sym: &str| footprint_for(&mk(pkg, joints, ""), sym).map(|l| l.key().to_string());
        for (pkg, j, sym) in [
            ("SOIC-8-208mil", 8, "U"), ("SOIC-16-300mil", 16, "U"), ("SOP-8", 8, "U"), ("SOIC-8", 9, "U"), ("TO-220AB", 5, "U"), ("TO-92", 2, "U"), ("SOT-23-6", 6, "Q_NMOS"), ("SOT-23", 3, "D"), ("SOD-123FL", 2, "D"), ("SMAF", 2, "D"),
            ("0603x4", 8, "R"), ("0603", 8, "R"), ("TO-220", 3, "Q_NMOS"), ("DIP-28", 28, "U"), ("TH,D6.3xL11mm", 2, "CP"), ("TH,D10xL16mm", 2, "CP"), ("HC-49S-SMD", 2, "Y"), ("-", 2, "R"), ("LQFP-48(7x7)", 49, "U"), ("TH right angle,P=2.54mm", 4, "J"),
        ] {
            assert_eq!(fp(pkg, j, sym), None, "{pkg} {sym}");
        }
        for (pkg, j, sym, want) in [
            ("SOIC-8", 8, "U", "SOIC-8"), ("SOT-23-3L", 3, "Q_PNP", "SOT-23"), ("SOT-23-5L", 5, "U", "SOT-23-5"), ("TSSOP-20", 20, "U", "TSSOP-20"), ("DIP-8", 8, "U", "DIP-8"), ("TH,D5xL11mm", 2, "CP", "CP_D5"), ("TH,D8xL12mm", 2, "CP", "CP_D8"),
            ("TH,D2.4xL6.3mm", 2, "R", "R_Axial"), ("TH,D=5mm", 2, "LED", "LED_D5"), ("DO-214AC(SMA)", 2, "D", "Diode_SMD:D_SMA"), ("SMB(DO-214AA)", 2, "D", "Diode_SMD:D_SMB"), ("2512", 2, "R", "Resistor_SMD:R_2512_6332Metric"),
        ] {
            assert_eq!(fp(pkg, j, sym).as_deref(), Some(want), "{pkg} {sym}");
        }
        for (cat, j, want) in [
            ("Resistors / Resistor Networks, Arrays", 8, "U"), ("Diodes / Bridge Rectifiers", 4, "U"), ("Diodes / Schottky Diodes", 2, "D"), ("Motor Driver ICs / Gate Drivers", 8, "U"), ("Optoelectronics / LED Indication - Discrete", 2, "LED"),
            ("Displays and LED Drivers / LED Drivers", 8, "U"), ("Capacitors / Aluminum Electrolytic Capacitors - SMD", 2, "CP"), ("Capacitors / Tantalum Capacitors", 2, "CP"), ("Filters and EMI Optimization / Ferrite Beads", 2, "L"),
            ("Crystals, Oscillators and Resonators / Crystals", 2, "Y"), ("Crystals, Oscillators and Resonators / Crystals", 4, "U"), ("Crystals, Oscillators and Resonators / Crystal Oscillators", 4, "U"), ("Power Management / Voltage Regulators - Linear, Low Drop Out (LDO) Regulators", 4, "U"),
            ("Circuit Protection / Resettable Fuses", 2, "U"), ("Switches / Tactile Switches", 4, "SW"),
        ] {
            assert_eq!(symbol_for(&mk("", j, cat)), want, "{cat}");
        }
    }

    #[test]
    fn a_board_is_checked_against_the_list() {
        let d = tmp("check");
        let l = sample(&d.0);
        let mut p = crate::pcb::tests::led_board();
        p.parts.truncate(1);
        let mk = |p: &mut Pcb, r: &str, f: &dyn Fn(&mut Part)| {
            let i = p.add_part("R", Some("R_0402"), None, [0.0, 0.0]).unwrap();
            p.parts[i].reference = r.into();
            f(&mut p.parts[i]);
        };
        p.parts.clear();
        let lc = |n: &str| vec![("LCSC".to_string(), n.to_string())];
        mk(&mut p, "R1", &|x| x.fields = lc("C1002"));
        mk(&mut p, "R2", &|x| x.mpn = "C1002".into());
        mk(&mut p, "R3", &|x| x.fields = lc("C1001"));
        mk(&mut p, "R4", &|_| {});
        mk(&mut p, "R5", &|x| x.fields = lc("C999"));
        mk(&mut p, "R6", &|x| (x.fields, x.mpn) = (lc("C1005"), "OTHER".into()));
        mk(&mut p, "R7", &|x| x.dnp = true);
        let rows = check(&p, &l, 10).unwrap();
        let of = |r: &str| rows.iter().find(|x| x.refs.iter().any(|y| y == r)).unwrap();
        assert_eq!((of("R1").refs.clone(), of("R1").needed, of("R1").problems.len(), of("R1").kind), (vec!["R1".to_string(), "R2".into()], 20, 0, Some(Kind::Basic)));
        assert!(of("R3").problems.is_empty() && of("R3").notes[0].contains("loading fee"));
        assert!(of("R4").problems[0].contains("no LCSC number"));
        assert!(of("R5").problems[0].contains("not in the list"));
        // another MPN, and an 0603 on an 0402 footprint
        assert!(of("R6").problems.iter().any(|x| x.contains("OTHER")) && of("R6").problems.iter().any(|x| x.contains("R_0603")), "{:?}", of("R6"));
        assert!(!rows.iter().any(|r| r.refs.contains(&"R7".to_string())));
        assert_eq!(check_summary(&rows), "6 parts, 1 without an LCSC number, 3 with a problem, 1 extended part type");
        // 50 boards need 50 of C1005, and 40 are there
        assert!(check(&p, &l, 50).unwrap().iter().any(|r| r.problems.iter().any(|x| x == "40 in stock, 50 needed")));
    }

    #[test]
    fn a_download_resumes_checks_and_updates() {
        let d = tmp("download");
        let files = sample_files("2026-12-22T02:20:09+00:00");
        let good = files[2].1.clone();
        let (url, web) = serve(files);
        let go = |c: bool| download(&url, &d.0, &Shared::default(), &AtomicBool::new(c));
        assert_eq!(go(true).unwrap_err(), CANCELLED);
        assert!(status(&d.0).is_none() && List::open(&d.0).err().unwrap().contains("isn't downloaded"));
        // a file that doesn't match its checksum is refused, and what was good stays
        web.lock().unwrap().0.insert("browse-b-001.jsonl.gz".into(), b"<html>".to_vec());
        assert!(go(false).unwrap_err().contains("checksum"));
        assert!(status(&d.0).is_none() && partial_bytes(&d.0) > 0);
        web.lock().unwrap().0.insert("browse-b-001.jsonl.gz".into(), good);
        std::fs::write(d.0.join("partial/browse-a-001.jsonl.gz"), b"cut sh").unwrap();
        web.lock().unwrap().1.clear();
        go(false).unwrap();
        let mut asked = web.lock().unwrap().1.clone();
        asked.sort();
        // the attribute table was there already
        assert_eq!(asked, ["browse-a-001.jsonl.gz", "browse-b-001.jsonl.gz", "manifest.json"]);
        let s = status(&d.0).unwrap();
        assert_eq!((s.date.as_str(), s.parts, partial_bytes(&d.0)), ("2026-12-22", 9, 0));
        // an update that fails leaves the old list; one that works replaces it
        for (n, b) in sample_files("2027-01-05T00:00:00+00:00") {
            web.lock().unwrap().0.insert(n, b);
        }
        let lut = web.lock().unwrap().0.remove("attributes-lut.json.gz").unwrap();
        assert!(go(false).unwrap_err().contains("404"));
        assert_eq!(status(&d.0).unwrap().date, "2026-12-22");
        web.lock().unwrap().0.insert("attributes-lut.json.gz".into(), lut);
        go(false).unwrap();
        assert_eq!(status(&d.0).unwrap().date, "2027-01-05");
        // a cut or changed file is named as damaged, not read
        let f = d.0.join(FILE);
        let b = std::fs::read(&f).unwrap();
        std::fs::write(&f, &b[..b.len() - 40]).unwrap();
        assert!(status(&d.0).is_none() && List::open(&d.0).err().unwrap().contains("damaged"));
        // another format is not read as this one
        web.lock().unwrap().0.insert("manifest.json".into(), br#"{"version": 5}"#.to_vec());
        assert!(go(false).unwrap_err().contains("update rCAD"));
        delete(&d.0).unwrap();
        assert!(!d.0.exists());
        delete(&d.0).unwrap();
    }

    /// The real list, when it is there: `RCAD_LCSC_DIR=… cargo test -- --ignored real_list --nocapture`.
    #[test]
    #[ignore]
    fn real_list_speed() {
        let dir = list_dir().unwrap();
        if std::env::var_os("RCAD_LCSC_GET").is_some() {
            let t = std::time::Instant::now();
            download_now(&dir).unwrap();
            eprintln!("download {:?}", t.elapsed());
        }
        let t = std::time::Instant::now();
        let l = List::open(&dir).unwrap();
        eprintln!("{:?} open {:?}, {} MB of text", status(&dir), t.elapsed(), l.text.len() / 1_000_000);
        for q in ["r", "10k 0402 1%", "100nF 50V X7R 0603", "NE555", "2N7002", "STM32F103C8T6", "C25804", "AMS1117-3.3", "red led 0805", "22uF 25V 1206", "zzz", "4k7 0603", "16MHz crystal 3225", "usb-c receptacle", "100 ohm 0603", "SOT-23-5 ldo 3.3V"] {
            let t = std::time::Instant::now();
            let f = l.search(&Query { text: q.into(), ..Default::default() }, 25).unwrap();
            let dt = t.elapsed();
            eprintln!("{q:24} {dt:>9.1?} {:>7} {}", f.total, f.note);
            for e in f.entries.iter().take(3) {
                let s = symbol_for(e);
                eprintln!("      {} {:?} {} {} {} | {s} {} {:?}", e.number(), e.kind, e.product.mpn, e.product.package, e.stock(), value_for(e, s), footprint_for(e, s).map(|l| l.key().to_string()));
            }
        }
        // every sure footprint of KiCad's is in its library, and joints match its pads
        let ix = crate::kicad_libs::index();
        let (mut n, mut sure, mut keys) = (0, 0, BTreeMap::<String, usize>::new());
        for b in (0..l.rows.len()).step_by(7).collect::<Vec<_>>().chunks(2000) {
            for e in l.entries(b).unwrap() {
                n += 1;
                let s = symbol_for(&e);
                if let Some(f) = footprint_for(&e, s) {
                    sure += 1;
                    if *keys.entry(f.key().into()).or_default() == 0 {
                        let pads = match (&f, &ix) {
                            (Land::Own(k), _) => crate::pcb_lib::footprint(k).map(|f| f.pin_numbers().len()),
                            (k, Some(ix)) => crate::kicad_libs::find_footprint(ix, k.key()).map(|f| f.pads as usize),
                            _ => None,
                        };
                        eprintln!("{} pads {pads:?} joints {} e.g. {} {}", f.key(), e.joints, e.number(), e.product.package);
                    }
                    *keys.entry(f.key().into()).or_default() += 1;
                }
            }
        }
        eprintln!("{sure} of {n} have a sure footprint");
    }
}
