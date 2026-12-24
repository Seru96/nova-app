//! Hojas de cálculo: leerlas, crearlas y cambiarlas conservando lo demás.

use super::Package;
use anyhow::{bail, Result};
use calamine::{DataRef, Reader, SheetType, Xlsx};
use std::collections::BTreeMap;
use std::io::Cursor;

/// Más celdas que las que Nova maneja de una vez.
const MAX_CELLS: usize = 2_000_000;

#[derive(Debug, Clone, PartialEq, Default)]
pub enum Value {
    #[default]
    Empty,
    Number(f64),
    /// Días desde 1900, que es como Excel guarda las fechas.
    Date(f64),
    Text(String),
    Bool(bool),
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Cell {
    pub value: Value,
    /// En inglés y sin el signo igual.
    pub formula: Option<String>,
    /// Formato numérico de Excel; vacío es el general.
    pub format: String,
    pub bold: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Sheet {
    pub name: String,
    /// Fila y columna, desde cero.
    pub cells: BTreeMap<(u32, u32), Cell>,
}

impl Sheet {
    pub fn size(&self) -> (u32, u32) {
        let rows = self.cells.keys().map(|(row, _)| row + 1).max().unwrap_or(0);
        let columns = self.cells.keys().map(|(_, column)| column + 1).max().unwrap_or(0);
        (rows, columns)
    }
}

pub fn column_name(column: u32) -> String {
    let mut name = String::new();
    let mut rest = column + 1;
    while rest > 0 {
        name.insert(0, char::from(b'A' + ((rest - 1) % 26) as u8));
        rest = (rest - 1) / 26;
    }
    name
}

pub fn name_of(row: u32, column: u32) -> String {
    format!("{}{}", column_name(column), row + 1)
}

/// Un formato de fecha lleva año, mes, día u hora fuera de los textos fijos.
pub fn is_date(format: &str) -> bool {
    let mut quoted = false;
    let mut bracket = false;
    let mut skip = false;
    for character in format.chars() {
        if std::mem::take(&mut skip) {
            continue;
        }
        match character {
            '\\' => skip = true,
            '"' => quoted = !quoted,
            '[' if !quoted => bracket = true,
            ']' if !quoted => bracket = false,
            'y' | 'Y' | 'd' | 'D' | 'm' | 'M' | 'h' | 'H' | 's' | 'S' if !quoted && !bracket => return true,
            _ => {}
        }
    }
    false
}

/// `2026-12-24`, con la hora si la tiene.
pub fn iso_date(serial: f64) -> String {
    // Excel cree que 1900 fue bisiesto; desde marzo de ese año, el origen es este.
    let origin = chrono::NaiveDate::from_ymd_opt(1899, 12, 30).unwrap_or_default().and_time(chrono::NaiveTime::MIN);
    let seconds = (serial * 86_400.0).round();
    if !(0.0..=2.6e11).contains(&seconds) {
        return serial.to_string();
    }
    let moment = origin + chrono::Duration::seconds(seconds as i64);
    if serial < 1.0 {
        moment.format("%H:%M:%S").to_string()
    } else if (seconds as i64) % 86_400 == 0 {
        moment.format("%Y-%m-%d").to_string()
    } else {
        moment.format("%Y-%m-%d %H:%M").to_string()
    }
}

pub fn load(bytes: &[u8]) -> Result<Vec<Sheet>> {
    // Abrirlo antes comprueba que no está cifrado ni esconde algo enorme.
    let package = Package::open(bytes)?;
    if !package.names().any(|name| name.eq_ignore_ascii_case("xl/workbook.xml")) {
        bail!("No es un libro de Excel válido.");
    }
    drop(package);
    let damaged = |error: calamine::XlsxError| anyhow::anyhow!("El libro de Excel está dañado: {error}");
    let mut book: Xlsx<_> = Xlsx::new(Cursor::new(bytes)).map_err(damaged)?;
    let names: Vec<String> = book
        .sheets_metadata()
        .iter()
        .filter(|sheet| sheet.typ == SheetType::WorkSheet)
        .map(|sheet| sheet.name.clone())
        .collect();
    let mut sheets = Vec::new();
    let mut total = 0;
    for name in names {
        let styles = book.worksheet_style(&name).map_err(damaged)?;
        let mut reader = book.worksheet_cells_reader(&name).map_err(damaged)?;
        let mut cells = BTreeMap::new();
        while let Some(found) = reader.next_cell_with_formula().map_err(damaged)? {
            let style = styles.get(found.pos);
            let format = style.and_then(|style| style.number_format.as_ref()).map(|format| {
                // El 14 es «la fecha corta del equipo», no la de Estados Unidos.
                if format.format_id == Some(14) { "dd/mm/yyyy".into() } else { format.format_code.clone() }
            });
            let format = format.filter(|format| format != "General").unwrap_or_default();
            let value = match found.value {
                DataRef::Int(number) => Value::Number(number as f64),
                DataRef::Float(number) => Value::Number(number),
                DataRef::String(text) => Value::Text(text),
                DataRef::SharedString(text) => Value::Text(text.to_string()),
                DataRef::Bool(flag) => Value::Bool(flag),
                DataRef::DateTime(date) => Value::Date(date.as_f64()),
                DataRef::DateTimeIso(text) | DataRef::DurationIso(text) => Value::Text(text),
                DataRef::Error(error) => Value::Error(error.to_string()),
                DataRef::Empty => Value::Empty,
            };
            let formula = found.formula.filter(|formula| !formula.trim().is_empty());
            if value == Value::Empty && formula.is_none() {
                continue;
            }
            total += 1;
            if total > MAX_CELLS {
                bail!("El libro de Excel tiene demasiadas celdas.");
            }
            let bold = style.and_then(|style| style.font.as_ref()).is_some_and(|font| font.is_bold());
            cells.insert(found.pos, Cell { value, formula, format, bold });
        }
        sheets.push(Sheet { name, cells });
    }
    Ok(sheets)
}

/// Valor tal como lo enseña un Excel en español.
pub fn shown(cell: &Cell) -> String {
    let (number, format) = match &cell.value {
        Value::Number(_) if cell.format.is_empty() || cell.format == "@" => return bare(&cell.value).replace('.', ","),
        Value::Number(number) => (*number, cell.format.as_str()),
        Value::Date(number) => (*number, if cell.format.is_empty() { "dd/mm/yyyy" } else { cell.format.as_str() }),
        Value::Bool(flag) => return if *flag { "VERDADERO" } else { "FALSO" }.into(),
        other => return bare(other),
    };
    match ironcalc_base::locale::get_locale("es") {
        Ok(locale) => {
            let shown = ironcalc_base::formatter::format::format_number(number, format, locale);
            if shown.error.is_some() { bare(&cell.value) } else { shown.text }
        }
        Err(_) => bare(&cell.value),
    }
}

/// Valor sin adornos, para que el modelo calcule o lo copie.
fn bare(value: &Value) -> String {
    match value {
        Value::Empty => String::new(),
        // Los decimales de más son errores de redondeo del ordenador.
        Value::Number(number) => ((number * 1e10).round() / 1e10).to_string(),
        Value::Date(serial) => iso_date(*serial),
        Value::Text(text) => text.clone(),
        Value::Bool(flag) => if *flag { "TRUE" } else { "FALSE" }.into(),
        Value::Error(error) => error.clone(),
    }
}

/// Cada hoja como una tabla con las letras y los números de Excel, para poder
/// referirse a sus celdas.
pub fn read(bytes: &[u8]) -> Result<String> {
    let mut sheets = load(bytes)?;
    // Los libros hechos por otros programas pueden venir sin calcular.
    if sheets.iter().any(|sheet| sheet.cells.values().any(|cell| cell.value == Value::Empty)) {
        super::calc::evaluate(&mut sheets)?;
    }
    Ok(describe(&sheets))
}

/// Las celdas como se verían en Excel, para enseñarlas en el chat. De un libro
/// muy grande solo va el principio.
pub fn grid(sheets: &[Sheet]) -> serde_json::Value {
    const ROWS: u32 = 300;
    const COLUMNS: u32 = 40;
    const SHEETS: usize = 20;
    let shown = sheets.iter().take(SHEETS).map(|sheet| {
        let (rows, columns) = sheet.size();
        let mut lines = vec![vec![serde_json::Value::from(""); columns.min(COLUMNS) as usize]; rows.min(ROWS) as usize];
        for ((row, column), cell) in &sheet.cells {
            let Some(place) = lines.get_mut(*row as usize).and_then(|line| line.get_mut(*column as usize)) else { continue };
            let text: String = shown(cell).chars().take(500).collect();
            // Los números van aparte para alinearlos a la derecha.
            *place = match cell.value {
                Value::Number(_) | Value::Date(_) => serde_json::json!([text]),
                _ => text.into(),
            };
        }
        serde_json::json!({ "name": sheet.name, "rows": lines, "total": [rows, columns] })
    });
    serde_json::json!({ "sheets": shown.collect::<Vec<_>>(), "more": sheets.len().saturating_sub(SHEETS) })
}

/// Lo mismo que [`grid`], en texto para el modelo.
pub fn grid_text(grid: &str) -> String {
    let grid: serde_json::Value = serde_json::from_str(grid).unwrap_or_default();
    let mut lines = Vec::new();
    for sheet in grid["sheets"].as_array().into_iter().flatten() {
        lines.push(format!("Hoja «{}»:", sheet["name"].as_str().unwrap_or_default()));
        for row in sheet["rows"].as_array().into_iter().flatten() {
            let cells = row.as_array().into_iter().flatten().map(|cell| cell[0].as_str().or(cell.as_str()).unwrap_or_default());
            lines.push(cells.collect::<Vec<_>>().join(" | "));
        }
    }
    lines.join("\n")
}

pub fn describe(sheets: &[Sheet]) -> String {
    let mut out = String::new();
    for sheet in sheets {
        let (rows, columns) = sheet.size();
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        if rows == 0 {
            out.push_str(&format!("## Hoja «{}» (vacía)", sheet.name));
            continue;
        }
        out.push_str(&format!("## Hoja «{}» (A1:{})\n\n", sheet.name, name_of(rows - 1, columns - 1)));
        // Una celda perdida en la columna XFD no debe crear miles de columnas.
        let used: std::collections::BTreeSet<u32> = sheet.cells.keys().map(|(_, column)| *column).collect();
        out.push_str("| |");
        for column in &used {
            out.push_str(&format!(" {} |", column_name(*column)));
        }
        out.push_str(&format!("\n|---|{}", "---|".repeat(used.len())));
        let mut current = None;
        let mut line: BTreeMap<u32, String> = BTreeMap::new();
        let write = |row: Option<u32>, line: &mut BTreeMap<u32, String>, out: &mut String| {
            let Some(row) = row else { return };
            out.push_str(&format!("\n| {} |", row + 1));
            for column in &used {
                out.push_str(&format!(" {} |", line.get(column).map_or("", String::as_str)));
            }
            line.clear();
        };
        for ((row, column), cell) in &sheet.cells {
            if current != Some(*row) {
                write(current, &mut line, &mut out);
                current = Some(*row);
            }
            let mut text = bare(&cell.value).replace('|', "\\|").replace(['\n', '\r'], " ");
            if let Some(formula) = &cell.formula {
                text = format!("{text} `={}`", formula.replace('|', "\\|"));
            }
            line.insert(*column, text.trim().into());
        }
        write(current, &mut line, &mut out);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_dates_are_those_of_excel() {
        assert_eq!([0, 25, 26, 701, 702, 16_383].map(column_name), ["A", "Z", "AA", "ZZ", "AAA", "XFD"]);
        assert_eq!(iso_date(46_380.0), "2026-12-24");
        assert_eq!(iso_date(46_380.5), "2026-12-24 12:00");
        assert_eq!(iso_date(0.25), "06:00:00");
        assert!(is_date("dd/mm/yyyy") && is_date("[$-C0A]d \"de\" mmmm"));
        assert!(!is_date("#,##0.00\\ \"USD\"") && !is_date("0%") && !is_date("[Red]0"));
    }
}
