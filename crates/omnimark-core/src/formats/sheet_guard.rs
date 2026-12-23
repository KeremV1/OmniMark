//! Checks `.xls` and `.ods` files before calamine opens them. calamine fills a dense grid for every
//! sheet while it opens the workbook, so a tiny file that names two distant cells could exhaust the
//! memory (which ends the whole program), and some damaged files make it loop forever.

use std::io::{BufReader, Cursor, Read};

use quick_xml::events::{BytesStart, Event};

use crate::error::{ConvertError, Result};
use crate::registry::ConvertContext;

/// Values and formulas that calamine may hold for all sheets together, empty ones included: about 2 GB.
/// A full `.xls` sheet has 16.8 million cells.
const MAX_CELLS: u64 = 64_000_000;
/// Cells one `.xls` sheet may announce.
const MAX_DECLARED: u64 = 20_000_000;
/// Text the repeated cells of an `.ods` file may add up to.
const MAX_TEXT: u64 = 512 * 1024 * 1024;
/// Largest `content.xml` of an `.ods` file, unpacked.
const MAX_CONTENT: u64 = 1024 * 1024 * 1024;
/// Bytes of the list of files that are searched for signs of encryption.
const MAX_MANIFEST: u64 = 16 * 1024 * 1024;
/// Records or XML events between cancellation checks.
const CANCEL_EVERY: usize = 65_536;

const OLE_MAGIC: &[u8] = b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1";

/// Fails with `Encrypted`, and with `SheetsTooLarge` or `Corrupt` when opening `bytes` with calamine would not be safe.
pub(crate) fn check(bytes: &[u8], ctx: &ConvertContext<'_>) -> Result<()> {
    if bytes.starts_with(OLE_MAGIC) {
        return match workbook_stream(bytes)? {
            Some(stream) => check_biff(&stream, ctx),
            None => Ok(()),
        };
    }
    check_ods(bytes, ctx)
}

/// The smallest rectangle around the used cells of a sheet.
#[derive(Default)]
struct Bounds(Option<[u64; 4]>);

impl Bounds {
    /// Adds the cells of `rows` × `columns` (first and last, inclusive).
    fn add(&mut self, rows: (u64, u64), columns: (u64, u64)) {
        let new = [rows.0, rows.1, columns.0, columns.1];
        self.0 = Some(match self.0 {
            None => new,
            Some(old) => [
                old[0].min(new[0]),
                old[1].max(new[1]),
                old[2].min(new[2]),
                old[3].max(new[3]),
            ],
        });
    }

    fn area(&self) -> u64 {
        self.0.map_or(0, |[top, bottom, left, right]| {
            (bottom - top + 1) * (right - left + 1)
        })
    }
}

fn within(cells: u64) -> Result<()> {
    if cells > MAX_CELLS {
        return Err(ConvertError::SheetsTooLarge);
    }
    Ok(())
}

fn damaged(what: &str) -> ConvertError {
    ConvertError::Corrupt(format!("damaged .xls file: {what}"))
}

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    let raw = bytes.get(at..at + 2)?;
    Some(u16::from_le_bytes([raw[0], raw[1]]))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    let raw = bytes.get(at..at + 4)?;
    Some(u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]))
}

fn u32s(bytes: &[u8]) -> impl Iterator<Item = u32> + '_ {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|raw| u32::from_le_bytes(*raw))
}

// ---------- The container of an .xls file (MS-CFB) ----------

const END_OF_CHAIN: u32 = 0xFFFF_FFFE;
/// Sector numbers from here on are markers.
const FIRST_MARKER: u32 = 0xFFFF_FFFA;

/// Sector `id` of `data`; the last one of a cut file may be shorter.
fn sector(data: &[u8], size: usize, id: u32) -> Result<&[u8]> {
    let start = id as usize * size;
    if start >= data.len() {
        return Err(damaged("a sector lies outside of the file"));
    }
    Ok(&data[start..data.len().min(start + size)])
}

/// The sectors from `first` on, up to `len` bytes. A chain that runs in a circle is an error.
fn chain(data: &[u8], size: usize, table: &[u32], first: u32, len: u64) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut id = first;
    while id != END_OF_CHAIN && (out.len() as u64) < len {
        if out.len() > data.len() {
            return Err(damaged("its sectors run in a circle"));
        }
        out.extend_from_slice(sector(data, size, id)?);
        id = *table
            .get(id as usize)
            .ok_or_else(|| damaged("a sector chain is broken"))?;
    }
    out.truncate(usize::try_from(len).unwrap_or(usize::MAX));
    Ok(out)
}

/// The stream with the cells, or `None` when the container has none (calamine then reports that).
fn workbook_stream(bytes: &[u8]) -> Result<Option<Vec<u8>>> {
    let header = bytes.get(..512).ok_or_else(|| damaged("no header"))?;
    let field = |at: usize| u32_at(header, at).unwrap_or(END_OF_CHAIN);
    let size = match u16_at(header, 30) {
        Some(9) => 512,
        Some(12) => 4096,
        _ => return Err(damaged("unknown sector size")),
    };
    let data = bytes.get(size..).unwrap_or_default();
    let sectors = data.len().div_ceil(size);

    // calamine reserves memory for these counts before it reads a sector.
    let (table_sectors, mini_sectors) = (field(44) as usize, field(64) as usize);
    if table_sectors > sectors || mini_sectors > sectors.min(8192) {
        return Err(damaged("impossible sector counts"));
    }

    let mut table_ids: Vec<u32> = u32s(&header[76..]).collect();
    let mut next = field(68);
    let mut visited = 0;
    while next < FIRST_MARKER {
        visited += 1;
        if visited > sectors {
            return Err(damaged("its sectors run in a circle"));
        }
        table_ids.extend(u32s(sector(data, size, next)?));
        next = table_ids.pop().unwrap_or(END_OF_CHAIN);
    }
    table_ids.retain(|id| *id < FIRST_MARKER);
    if table_ids.len() > sectors {
        return Err(damaged("impossible sector counts"));
    }
    let mut table = Vec::new();
    for id in table_ids {
        table.extend(u32s(sector(data, size, id)?));
    }

    let folders = chain(data, size, &table, field(48), u64::MAX)?;
    let entry = |raw: &[u8; 128]| {
        let name: Vec<u16> = raw[..64]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .take_while(|c| *c != 0)
            .collect();
        let low = u64::from(u32_at(raw, 120).unwrap_or(0));
        let high = u64::from(u32_at(raw, 124).unwrap_or(0));
        let len = if size == 512 { low } else { low | high << 32 };
        let first = u32_at(raw, 116).unwrap_or(END_OF_CHAIN);
        (String::from_utf16_lossy(&name), first, len)
    };
    let entries: Vec<_> = folders.as_chunks::<128>().0.iter().map(entry).collect();
    let Some((_, root_first, root_len)) = entries.first() else {
        return Err(damaged("no folder list"));
    };
    let (mini_table, mini_data) = if mini_sectors > 0 {
        let raw = chain(
            data,
            size,
            &table,
            field(60),
            mini_sectors as u64 * size as u64,
        )?;
        let mini_data = chain(data, size, &table, *root_first, *root_len)?;
        (u32s(&raw).collect(), mini_data)
    } else {
        (Vec::new(), Vec::new())
    };

    // A password-protected .xlsx file is wrapped in this container.
    if entries.iter().any(|(name, ..)| name == "EncryptedPackage") {
        return Err(ConvertError::Encrypted);
    }
    for wanted in ["Workbook", "Book", "WORKBOOK", "BOOK"] {
        if let Some((_, first, len)) = entries.iter().find(|(name, ..)| name == wanted) {
            return if *len < 4096 {
                chain(&mini_data, 64, &mini_table, *first, *len).map(Some)
            } else {
                chain(data, size, &table, *first, *len).map(Some)
            };
        }
    }
    Ok(None)
}

// ---------- The records of an .xls file (MS-XLS) ----------

/// `(type, data)` of each record; ends at the first one that is cut off.
fn records(mut stream: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
    std::iter::from_fn(move || {
        let kind = u16_at(stream, 0)?;
        let end = 4 + usize::from(u16_at(stream, 2)?);
        let data = stream.get(4..end)?;
        stream = &stream[end..];
        Some((kind, data))
    })
}

fn check_biff(stream: &[u8], ctx: &ConvertContext<'_>) -> Result<()> {
    const END: u16 = 0x000A;
    const FILE_PASS: u16 = 0x002F;
    let mut globals = records(stream).take_while(|(kind, _)| *kind != END);
    // The contents of the other records are scrambled then and say nothing about the sheets.
    if globals.any(|(kind, _)| kind == FILE_PASS) {
        return Err(ConvertError::Encrypted);
    }
    let sheets: Vec<usize> = records(stream)
        .take_while(|(kind, _)| *kind != END)
        .filter(|(kind, _)| *kind == 0x0085)
        .filter_map(|(_, data)| u32_at(data, 0))
        .map(|at| at as usize)
        .collect();
    let mut covered = 0;
    let mut seen = 0usize;
    for at in sheets {
        let Some(sheet) = stream.get(at..) else {
            return Err(damaged("a sheet lies outside of the file"));
        };
        let (mut cells, mut formulas) = (Bounds::default(), Bounds::default());
        // Where calamine puts the text result of a formula, also when no formula came before.
        let mut formula_at = (0, 0);
        for (kind, data) in records(sheet).take_while(|(kind, _)| *kind != END) {
            seen += 1;
            if seen.is_multiple_of(CANCEL_EVERY) {
                ctx.check_cancel()?;
                // Sheets do not overlap, so there are never more records than fit into the stream.
                if seen > stream.len() / 4 {
                    return Err(damaged("its sheets overlap"));
                }
            }
            if kind == 0x0200 {
                if declared_cells(data)? > MAX_DECLARED {
                    return Err(ConvertError::SheetsTooLarge);
                }
                continue;
            }
            if kind == 0x0207 {
                let (row, column) = formula_at;
                cells.add((row, row), (column, column));
                continue;
            }
            let (Some(row), Some(column)) = (u16_at(data, 0), u16_at(data, 2)) else {
                continue;
            };
            let (row, column) = (u64::from(row), u64::from(column));
            match kind {
                0x0006 => {
                    cells.add((row, row), (column, column));
                    formulas.add((row, row), (column, column));
                    formula_at = (row, column);
                }
                0x0203 | 0x0204 | 0x0205 | 0x00D6 | 0x00FD | 0x027E => {
                    cells.add((row, row), (column, column));
                }
                // Many numbers in one row, six bytes each.
                0x00BD => {
                    let count = (data.len().saturating_sub(6) / 6) as u64;
                    cells.add((row, row), (column, column + count.saturating_sub(1)));
                }
                _ => {}
            }
        }
        covered += cells.area() + formulas.area();
        within(covered)?;
    }
    Ok(())
}

/// Cells a `Dimensions` record announces; calamine reserves memory for all of them.
fn declared_cells(data: &[u8]) -> Result<u64> {
    let short = |at| u16_at(data, at).map_or(0, u64::from);
    let long = |at| u32_at(data, at).map_or(0, u64::from);
    let (top, bottom, left, right) = match data.len() {
        10 => (short(0), short(2), short(4), short(6)),
        14 => (long(0), long(4), short(8), short(10)),
        // Not readable; calamine says so.
        _ => return Ok(0),
    };
    let left = if left > 0xFF || right < left { 0 } else { left };
    if bottom == 0 || right == 0 {
        return Ok(1);
    }
    if bottom < top {
        return Err(damaged("a sheet ends before it starts"));
    }
    Ok((bottom - top) * (right - left))
}

// ---------- .ods ----------

fn check_ods(bytes: &[u8], ctx: &ConvertContext<'_>) -> Result<()> {
    let Ok(mut zip) = zip::ZipArchive::new(Cursor::new(bytes)) else {
        return Ok(()); // Not a ZIP: calamine reports that.
    };
    if zip.index_for_name("content.xml").is_none() {
        return Ok(());
    }
    if let Ok(manifest) = zip.by_name("META-INF/manifest.xml") {
        let mut text = Vec::new();
        manifest.take(MAX_MANIFEST).read_to_end(&mut text)?;
        if String::from_utf8_lossy(&text).contains("encryption-data") {
            return Err(ConvertError::Encrypted);
        }
    }
    let content = zip.by_name("content.xml").map_err(ConvertError::corrupt)?;
    check_ods_content(content, ctx)
}

/// One table while it is read.
#[derive(Default)]
struct Table {
    cells: Bounds,
    formulas: Bounds,
    /// Rows so far, repeated ones included.
    rows: u64,
    /// Cells calamine keeps for the rows as written.
    kept: u64,
}

struct Row {
    repeat: u64,
    columns: u64,
    /// Columns up to the last used one.
    used: u64,
}

struct Cell {
    repeat: u64,
    text: u64,
}

/// What the attributes of a cell, row or `text:s` element say.
#[derive(Default)]
struct Attributes {
    /// Repeated rows or columns, or the number of spaces.
    count: Option<u64>,
    has_value: bool,
    has_formula: bool,
    /// Length of the values that calamine copies.
    length: u64,
}

/// Fails for broken and doubled attributes, which calamine could read in another way.
fn attributes(element: &BytesStart<'_>) -> Result<Attributes> {
    let mut found = Attributes::default();
    for attribute in element.attributes() {
        let attribute = attribute.map_err(ConvertError::corrupt)?;
        let value = attribute
            .normalized_value(quick_xml::XmlVersion::Implicit1_0)
            .map_err(ConvertError::corrupt)?;
        match attribute.key.as_ref() {
            "table:number-rows-repeated" | "table:number-columns-repeated" | "text:c" => {
                found.count = Some(value.parse().map_err(ConvertError::corrupt)?);
            }
            "table:formula" => {
                found.has_formula = !value.is_empty();
                found.length += value.len() as u64;
            }
            "office:value-type"
            | "office:value"
            | "office:string-value"
            | "office:date-value"
            | "office:time-value"
            | "office:boolean-value" => {
                found.has_value = true;
                found.length += value.len() as u64;
            }
            _ => {}
        }
    }
    Ok(found)
}

/// Follows calamine: a sheet reaches from a `table:table` start to the next `table:table` end, and only
/// rows directly in it and cells directly in those count.
fn check_ods_content(content: impl Read, ctx: &ConvertContext<'_>) -> Result<()> {
    const MAX_ROWS: u64 = 1_048_576;
    const MAX_COLUMNS: u64 = 16_384;
    const TABLE: &str = "table:table";
    const ROW: &str = "table:table-row";
    const CELL: &str = "table:table-cell";
    const COVERED_CELL: &str = "table:covered-table-cell";

    let content = BufReader::new(content.take(MAX_CONTENT + 1));
    let mut reader = quick_xml::Reader::from_reader(content);
    // An empty element is reported as a start and an end, as in calamine.
    reader.config_mut().expand_empty_elements = true;
    let mut buf = Vec::new();
    let mut open = 0usize;
    let (mut covered, mut text) = (0u64, 0u64);
    let mut table: Option<Table> = None;
    let mut row: Option<Row> = None;
    let mut cell: Option<Cell> = None;
    for seen in 1usize.. {
        if seen.is_multiple_of(CANCEL_EVERY) {
            ctx.check_cancel()?;
        }
        buf.clear();
        let event = reader
            .read_event_into(&mut buf)
            .map_err(ConvertError::corrupt)?;
        if reader.buffer_position() > MAX_CONTENT {
            return Err(ConvertError::SheetsTooLarge);
        }
        match &event {
            Event::Start(e) => {
                open += 1;
                let name = e.name();
                let name = name.as_ref();
                match (&mut table, &mut row, &mut cell) {
                    (_, Some(_), _) if name == TABLE || name == ROW => return Err(nested()),
                    (Some(_), _, _) if name == TABLE => return Err(nested()),
                    (_, _, Some(_)) if name == CELL || name == COVERED_CELL => return Err(nested()),
                    (_, _, Some(cell)) if name == "text:s" => {
                        let spaces = attributes(e)?.count.unwrap_or(1);
                        cell.text = cell.text.saturating_add(spaces);
                    }
                    (_, _, Some(cell)) => cell.text = cell.text.saturating_add(1),
                    (None, _, _) if name == TABLE => table = Some(Table::default()),
                    (Some(table), None, _) if name == ROW => {
                        let left = MAX_ROWS.saturating_sub(table.rows);
                        row = Some(Row {
                            // Also a row that is repeated 0 times takes memory while it is read.
                            repeat: attributes(e)?.count.unwrap_or(1).min(left).max(1),
                            columns: 0,
                            used: 0,
                        });
                    }
                    (Some(table), Some(row), None) if name == CELL || name == COVERED_CELL => {
                        let found = attributes(e)?;
                        let left = MAX_COLUMNS.saturating_sub(row.columns);
                        let times = found.count.unwrap_or(1).min(left);
                        if times > 0 && (found.has_value || found.has_formula) {
                            let rows = (table.rows, table.rows + row.repeat - 1);
                            let columns = (row.columns, row.columns + times - 1);
                            if found.has_value {
                                table.cells.add(rows, columns);
                            }
                            if found.has_formula {
                                table.formulas.add(rows, columns);
                            }
                            table.kept += columns.1 + 1 - row.used;
                            row.used = columns.1 + 1;
                            // A value and a formula for each of them.
                            within(2 * table.kept)?;
                        }
                        row.columns += times;
                        cell = Some(Cell {
                            repeat: times.max(1) * row.repeat,
                            text: found.length,
                        });
                    }
                    _ => {}
                }
            }
            Event::End(e) => {
                open = open.saturating_sub(1);
                match e.name().as_ref() {
                    CELL | COVERED_CELL => {
                        if let Some(cell) = cell.take() {
                            text = text.saturating_add(cell.text.saturating_mul(cell.repeat));
                        }
                    }
                    ROW => {
                        if let (Some(table), Some(row)) = (&mut table, row.take()) {
                            table.rows += row.repeat;
                        }
                    }
                    TABLE => {
                        if let Some(table) = table.take() {
                            covered += table.cells.area() + table.formulas.area();
                            within(covered)?;
                        }
                    }
                    _ => {}
                }
            }
            Event::Text(_) | Event::CData(_) | Event::GeneralRef(_) => {
                if let Some(cell) = &mut cell {
                    // The markup is never shorter than its text.
                    cell.text = cell.text.saturating_add(event.len() as u64);
                }
            }
            // calamine waits for the end of a cut table forever.
            Event::Eof if open > 0 => {
                return Err(ConvertError::Corrupt(
                    "content.xml ends in the middle of a table".into(),
                ))
            }
            Event::Eof => break,
            _ => {}
        }
        if text > MAX_TEXT {
            return Err(ConvertError::SheetsTooLarge);
        }
    }
    Ok(())
}

fn nested() -> ConvertError {
    ConvertError::Corrupt("a table lies inside of another one".into())
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;
    use crate::error::ErrorKind;
    use crate::formats::xlsx::XlsxConverter;
    use crate::registry::Converter;
    use crate::{CancelToken, ConvertOptions, Document, Input};

    fn convert_with(name: &str, bytes: Vec<u8>, cancel: &CancelToken) -> Result<Document> {
        let input = Input {
            path: name.into(),
            bytes,
        };
        let options = ConvertOptions::default();
        let mut assets = crate::assets::NullAssetSink;
        let progress = |_: f32| {};
        let mut ctx = ConvertContext {
            options: &options,
            assets: &mut assets,
            cancel,
            progress: &progress,
        };
        XlsxConverter.convert(&input, &mut ctx)
    }

    fn convert(name: &str, bytes: Vec<u8>) -> Result<Document> {
        convert_with(name, bytes, &CancelToken::new())
    }

    fn kind(name: &str, bytes: Vec<u8>) -> ErrorKind {
        convert(name, bytes).unwrap_err().kind()
    }

    fn record(kind: u16, data: &[u8]) -> Vec<u8> {
        let mut out = kind.to_le_bytes().to_vec();
        out.extend((data.len() as u16).to_le_bytes());
        out.extend(data);
        out
    }

    fn number(row: u16, column: u16, value: f64) -> Vec<u8> {
        let mut data = [row.to_le_bytes(), column.to_le_bytes(), [0, 0]].concat();
        data.extend(value.to_le_bytes());
        record(0x0203, &data)
    }

    fn dimensions(rows: (u32, u32), columns: (u16, u16)) -> Vec<u8> {
        let mut data = [rows.0.to_le_bytes(), rows.1.to_le_bytes()].concat();
        data.extend([columns.0.to_le_bytes(), columns.1.to_le_bytes(), [0, 0]].concat());
        record(0x0200, &data)
    }

    /// A workbook whose sheets hold `sheets[i]` between their BOF and EOF records.
    fn xls(sheets: &[Vec<u8>]) -> Vec<u8> {
        let bof = |kind: u16| {
            let mut data = [0x0600u16.to_le_bytes(), kind.to_le_bytes()].concat();
            data.extend([0; 12]);
            record(0x0809, &data)
        };
        let bound = |at: u32, n: usize| {
            let mut data = at.to_le_bytes().to_vec();
            data.extend([0, 0, 2, 0, b'S', b'0' + n as u8]);
            record(0x0085, &data)
        };
        let globals = bof(5).len() + sheets.len() * bound(0, 0).len() + 4;
        let mut stream = bof(5);
        let mut at = globals;
        for (n, sheet) in sheets.iter().enumerate() {
            stream.extend(bound(at as u32, n));
            at += bof(0x10).len() + sheet.len() + 4;
        }
        stream.extend(record(0x000A, &[]));
        for sheet in sheets {
            stream.extend(bof(0x10));
            stream.extend(sheet);
            stream.extend(record(0x000A, &[]));
        }
        container("/Workbook", &stream)
    }

    fn container(name: &str, stream: &[u8]) -> Vec<u8> {
        let memory = Cursor::new(Vec::new());
        let mut file = cfb::CompoundFile::create_with_version(cfb::Version::V3, memory).unwrap();
        file.create_stream(name).unwrap().write_all(stream).unwrap();
        file.flush().unwrap();
        file.into_inner().into_inner()
    }

    fn ods(table: &str) -> Vec<u8> {
        let content = format!(
            r#"<?xml version="1.0"?><office:document-content xmlns:office="o" xmlns:table="t" xmlns:text="x"><office:body><office:spreadsheet>{table}</office:spreadsheet></office:body></office:document-content>"#
        );
        ods_file(content.as_bytes(), b"<manifest/>")
    }

    fn ods_file(content: &[u8], manifest: &[u8]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        for (name, data) in [
            (
                "mimetype",
                &b"application/vnd.oasis.opendocument.spreadsheet"[..],
            ),
            ("META-INF/manifest.xml", manifest),
            ("content.xml", content),
        ] {
            zip.start_file(name, options).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn small_xls_sheets_are_read() {
        let sheet = [
            dimensions((0, 2), (0, 2)),
            number(0, 0, 7.0),
            number(1, 1, 8.0),
        ]
        .concat();
        let doc = convert("a.xls", xls(&[sheet.clone(), sheet])).unwrap();
        assert!(doc.markdown.contains("## S0\n\n| 7 |  |"), "{doc:?}");
        assert!(doc.markdown.contains("## S1"));
    }

    #[test]
    fn a_large_xls_stream_is_read_from_the_big_sectors() {
        let cells: Vec<u8> = (0..2000).flat_map(|row| number(row, 0, 5.0)).collect();
        let doc = convert("a.xls", xls(&[cells])).unwrap();
        assert_eq!(doc.markdown.matches("| 5 |").count(), 2000);
    }

    #[test]
    fn distant_xls_cells_are_refused() {
        let sheet = [number(0, 0, 1.0), number(65535, 65535, 2.0)].concat();
        assert_eq!(kind("a.xls", xls(&[sheet])), ErrorKind::TooLarge);
        // Each sheet alone is fine, all of them together are not.
        let full = [number(0, 0, 1.0), number(65535, 255, 2.0)].concat();
        assert_eq!(kind("a.xls", xls(&vec![full; 4])), ErrorKind::TooLarge);
        // The text of a formula that is not there goes to the first cell.
        let text = [record(0x0207, &[0, 0]), number(65535, 65535, 2.0)].concat();
        assert_eq!(kind("a.xls", xls(&[text])), ErrorKind::TooLarge);
    }

    #[test]
    fn a_password_is_reported_before_scrambled_records() {
        let huge = dimensions((0, u32::MAX), (0, 256));
        let mut stream = record(0x002F, &[1, 0, 1, 0]);
        stream.extend(huge);
        for name in ["/Workbook", "/EncryptedPackage"] {
            let locked = container(name, &stream);
            assert_eq!(kind("a.xls", locked), ErrorKind::Encrypted);
        }

        let manifest = b"<manifest><manifest:encryption-data/></manifest>";
        let locked = ods_file(b"\x8f\x01scrambled", manifest);
        assert_eq!(kind("a.ods", locked), ErrorKind::Encrypted);
    }

    #[test]
    fn impossible_xls_dimensions_are_refused() {
        let huge = dimensions((0, u32::MAX), (0, 256));
        assert_eq!(kind("a.xls", xls(&[huge])), ErrorKind::TooLarge);
        let inverted = dimensions((900, 5), (0, 3));
        assert_eq!(kind("a.xls", xls(&[inverted])), ErrorKind::Corrupt);
    }

    #[test]
    fn circular_xls_sectors_end_with_an_error() {
        let good = xls(&[number(0, 0, 1.0)]);
        // The list of table sectors continues in sector 0, whose last entry is made to be 0 again.
        let mut circular = good.clone();
        circular[68..72].copy_from_slice(&0u32.to_le_bytes());
        circular[1020..1024].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(kind("a.xls", circular), ErrorKind::Corrupt);
        // A count that would reserve 16 GB.
        let mut counts = good;
        counts[44..48].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(kind("a.xls", counts), ErrorKind::Corrupt);
    }

    #[test]
    fn repeated_ods_cells_are_refused_when_they_cover_too_much() {
        let value = r#"office:value-type="float" office:value="1""#;
        let filled = format!(
            r#"<table:table table:name="A"><table:table-row table:number-rows-repeated="1048576"><table:table-cell table:number-columns-repeated="200" {value}/></table:table-row></table:table>"#
        );
        assert_eq!(kind("a.ods", ods(&filled)), ErrorKind::TooLarge);
        let long = "x".repeat(100_000);
        let text = format!(
            r#"<table:table table:name="A"><table:table-row table:number-rows-repeated="1000"><table:table-cell table:number-columns-repeated="1000" office:value-type="string"><text:p>{long}</text:p></table:table-cell></table:table-row></table:table>"#
        );
        assert_eq!(kind("a.ods", ods(&text)), ErrorKind::TooLarge);
        let spaces = r#"<table:table table:name="A"><table:table-row><table:table-cell office:value-type="string"><text:p><text:s text:c="100000000000"/></text:p></table:table-cell></table:table-row></table:table>"#;
        assert_eq!(kind("a.ods", ods(spaces)), ErrorKind::TooLarge);
        let entities = text.replace(&long, &"&amp;".repeat(1_000));
        assert_eq!(kind("a.ods", ods(&entities)), ErrorKind::TooLarge);
        // Rows that are repeated 0 times are still read.
        let row = format!(
            r#"<table:table-row table:number-rows-repeated="0"><table:table-cell table:number-columns-repeated="16384" {value}/></table:table-row>"#
        );
        let none = format!(
            r#"<table:table table:name="A">{}</table:table>"#,
            row.repeat(3_000)
        );
        assert_eq!(kind("a.ods", ods(&none)), ErrorKind::TooLarge);
    }

    #[test]
    fn a_large_ods_sheet_does_not_stop_the_others() {
        let value = r#"office:value-type="float" office:value="1""#;
        let large = format!(
            r#"<table:table table:name="A"><table:table-row><table:table-cell {value}/></table:table-row><table:table-row table:number-rows-repeated="700000"><table:table-cell/></table:table-row><table:table-row><table:table-cell table:number-columns-repeated="19"/><table:table-cell {value}/></table:table-row></table:table>"#
        );
        let small = format!(
            r#"<table:table table:name="B"><table:table-row><table:table-cell {value}/></table:table-row></table:table>"#
        );
        let doc = convert("a.ods", ods(&format!("{large}{small}"))).unwrap();
        assert_eq!(doc.markdown, "## B\n\n| 1 |\n| --- |");
        assert_eq!(doc.warnings.len(), 1);
    }

    #[test]
    fn nested_and_doubled_ods_markup_is_refused() {
        let nested = r#"<table:table table:name="A"><table:table-row><table:table-cell office:value-type="float" office:value="1"/></table:table-row><table:table/></table:table>"#;
        assert_eq!(kind("a.ods", ods(nested)), ErrorKind::Corrupt);
        let doubled = r#"<table:table table:name="A"><table:table-row><table:table-cell table:number-columns-repeated="9" table:number-columns-repeated="9"/></table:table-row></table:table>"#;
        assert_eq!(kind("a.ods", ods(doubled)), ErrorKind::Corrupt);
    }

    #[test]
    fn empty_ods_repeats_at_the_end_are_ordinary() {
        let table = r#"<table:table table:name="A"><table:table-row><table:table-cell office:value-type="float" office:value="7"><text:p>7</text:p></table:table-cell><table:table-cell table:number-columns-repeated="16383"/></table:table-row><table:table-row table:number-rows-repeated="1048575"><table:table-cell table:number-columns-repeated="16384"/></table:table-row></table:table>"#;
        let doc = convert("a.ods", ods(table)).unwrap();
        assert_eq!(doc.markdown, "## A\n\n| 7 |\n| --- |");
    }

    #[test]
    fn a_cut_ods_table_ends_with_an_error() {
        let cut =
            br#"<office:body><table:table table:name="A"><table:table-row></table:table-row>"#;
        assert_eq!(
            kind("a.ods", ods_file(cut, b"<manifest/>")),
            ErrorKind::Corrupt
        );
    }

    #[test]
    fn the_check_can_be_cancelled() {
        let cancel = CancelToken::new();
        cancel.cancel();
        let rows = "<table:table-row></table:table-row>".repeat(CANCEL_EVERY);
        let table = format!(r#"<table:table table:name="A">{rows}</table:table>"#);
        let error = convert_with("a.ods", ods(&table), &cancel).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Cancelled);
    }
}
