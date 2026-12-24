//! Crear libros de Excel y cambiar los que ya existen.

use super::calc::{canonical, evaluate, for_file};
use super::sheet::{column_name, is_date, load, name_of, Cell, Sheet, Value};
use super::xml::{Document, Element, Node};
use super::{shorten, Made, Package};
use anyhow::{anyhow, bail, Context, Result};
use regex::Regex;
use rust_xlsxwriter::{Chart, ChartType, Color, Format, FormatAlign, FormatBorder, Formula, Workbook};
use serde_json::Value as Json;
use std::collections::BTreeMap;
use std::sync::LazyLock;

const EURO: &str = "#,##0.00\\ \"€\"";
const DATE: &str = "dd/mm/yyyy";
const MAX_ROWS: usize = 100_000;
const MAX_COLUMNS: usize = 500;
const SHEET_TYPE: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml";

// ------------------------------------------------- Lo que escribe el modelo ---

/// Nombre sencillo o formato de Excel.
fn format_code(name: &str) -> String {
    match name.trim().to_lowercase().as_str() {
        "euro" | "euros" | "eur" | "€" | "moneda" | "currency" => EURO.into(),
        "dollar" | "dólar" | "dolar" | "usd" | "$" => "\"$\"#,##0.00".into(),
        "percent" | "porcentaje" | "%" => "0.0%".into(),
        "date" | "fecha" => DATE.into(),
        "datetime" | "fecha y hora" => "dd/mm/yyyy hh:mm".into(),
        "time" | "hora" => "hh:mm".into(),
        "integer" | "entero" => "#,##0".into(),
        "decimal" | "number" | "número" | "numero" => "#,##0.00".into(),
        "text" | "texto" => "@".into(),
        "general" | "" => String::new(),
        _ => name.trim().to_string(),
    }
}

static ISO_DATE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(\d{4})-(\d{2})-(\d{2})(?:[T ](\d{2}):(\d{2})(?::\d{2})?)?$").expect("patrón fijo y probado")
});
static LOCAL_DATE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\d{1,2})/(\d{1,2})/(\d{4})$").expect("patrón fijo y probado"));
static MONEY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([-+]?)\s*([$€]?)\s*([\d.,]*\d)\s*([$€%]?)$").expect("patrón fijo y probado"));

fn serial(year: i32, month: u32, day: u32) -> Option<f64> {
    let origin = chrono::NaiveDate::from_ymd_opt(1899, 12, 30)?;
    let days = (chrono::NaiveDate::from_ymd_opt(year, month, day)? - origin).num_days();
    // Antes de marzo de 1900 Excel cuenta de otra manera.
    (days > 60).then_some(days as f64)
}

/// Lee «1.234,50» y «1,234.50». Sin moneda, un punto es siempre decimal.
fn amount(digits: &str, money: bool) -> Option<f64> {
    let (dot, comma) = (digits.rfind('.'), digits.rfind(','));
    let decimal = match (dot, comma) {
        (Some(dot), Some(comma)) => Some(if dot > comma { '.' } else { ',' }),
        (None, Some(at)) => (digits.len() - at != 4 || digits.matches(',').count() == 1 && !money).then_some(','),
        (Some(at), None) => (digits.len() - at != 4 || !money).then_some('.'),
        (None, None) => None,
    };
    let clean: String = digits
        .chars()
        .filter_map(|character| match character {
            '.' | ',' if Some(character) == decimal => Some('.'),
            '.' | ',' => None,
            other => Some(other),
        })
        .collect();
    clean.parse().ok()
}

/// Un texto que en realidad es un número, una fecha o un importe. Los códigos
/// con ceros delante y los teléfonos largos se quedan como texto.
fn recognise(text: &str) -> Option<(Value, &'static str)> {
    let text = text.trim();
    if let Some(found) = ISO_DATE.captures(text) {
        let part = |index: usize| found.get(index).and_then(|part| part.as_str().parse::<u32>().ok());
        let day = serial(part(1)? as i32, part(2)?, part(3)?)?;
        return Some(match (part(4), part(5)) {
            (Some(hour), Some(minute)) if hour < 24 && minute < 60 => {
                (Value::Date(day + f64::from(hour * 60 + minute) / 1_440.0), "dd/mm/yyyy hh:mm")
            }
            _ => (Value::Date(day), DATE),
        });
    }
    if let Some(found) = LOCAL_DATE.captures(text) {
        let part = |index: usize| found[index].parse::<u32>().ok();
        return Some((Value::Date(serial(part(3)? as i32, part(2)?, part(1)?)?), DATE));
    }
    let found = MONEY.captures(text)?;
    let (sign, before, digits, after) = (&found[1], &found[2], &found[3], &found[4]);
    let unit = if before.is_empty() { after } else { before };
    let plain = digits.chars().all(|character| character.is_ascii_digit());
    let padded = digits.len() > 1 && digits.starts_with('0') && !digits.starts_with("0.") && !digits.starts_with("0,");
    if sign == "+" || padded || unit.is_empty() && plain && digits.len() > 8 || digits.matches(['.', ',']).count() > 1 && unit.is_empty() {
        return None;
    }
    let number = amount(digits, matches!(unit, "€" | "$"))? * if sign == "-" { -1.0 } else { 1.0 };
    Some(match unit {
        "€" => (Value::Number(number), EURO),
        "$" => (Value::Number(number), "\"$\"#,##0.00"),
        "%" => (Value::Number(number / 100.0), "0.0%"),
        _ => (Value::Number(number), ""),
    })
}

/// Celda a partir de lo que escribe el modelo. `format` es el de su columna.
fn cell(value: &Json, format: Option<&str>, names: &[String]) -> Result<Cell> {
    let fixed = format.map(format_code);
    let mut own = "";
    let mut formula = None;
    let value = match value {
        Json::Null => Value::Empty,
        Json::Bool(flag) => Value::Bool(*flag),
        Json::Number(number) => Value::Number(number.as_f64().context("número no válido")?),
        Json::String(text) if text.trim().is_empty() => Value::Empty,
        Json::String(text) if text.trim_start().starts_with('=') && text.trim().len() > 1 => {
            formula = Some(canonical(text, names));
            Value::Empty
        }
        Json::String(text) if fixed.as_deref() == Some("@") => Value::Text(text.clone()),
        Json::String(text) => match recognise(text) {
            Some((value, format)) => {
                own = format;
                value
            }
            None => Value::Text(text.clone()),
        },
        Json::Array(_) | Json::Object(_) => bail!("Cada celda es un texto, un número o una fórmula, no una lista."),
    };
    // Una fecha con formato de moneda se vería como un número enorme.
    let fixed = fixed.filter(|fixed| !matches!(value, Value::Date(_)) || is_date(fixed));
    let format = match (&value, fixed) {
        (Value::Text(_), Some(fixed)) if fixed != "@" => String::new(),
        (_, Some(fixed)) => fixed,
        (_, None) => own.into(),
    };
    let value = match value {
        Value::Number(number) if is_date(&format) => Value::Date(number),
        other => other,
    };
    Ok(Cell { value, formula, format, bold: false })
}

/// Excel no admite cualquier nombre de hoja.
fn sheet_name(name: &str, used: &[String]) -> String {
    let clean: String = name.chars().map(|c| if r"[]:*?/\".contains(c) || c.is_control() { ' ' } else { c }).collect();
    let clean = clean.trim().trim_matches('\'').trim();
    let base: String = if clean.is_empty() { "Hoja".into() } else { clean.chars().take(27).collect() };
    let mut name = if clean.chars().count() <= 31 && !clean.is_empty() { clean.to_string() } else { base.clone() };
    let mut number = 2;
    while used.iter().any(|other| other.to_lowercase() == name.to_lowercase()) {
        name = format!("{base} {number}");
        number += 1;
    }
    name
}

fn rows_of(value: &Json) -> Result<Vec<&Vec<Json>>> {
    let rows = value.as_array().context("Faltan las filas: «rows» es una lista de listas.")?;
    if rows.len() > MAX_ROWS {
        bail!("Son demasiadas filas para escribirlas de una vez.");
    }
    rows.iter()
        .map(|row| {
            let row = row.as_array().context("Cada fila de «rows» es una lista de celdas, como [\"Luz\", 50].")?;
            if row.len() > MAX_COLUMNS {
                bail!("Una fila tiene demasiadas columnas.");
            }
            Ok(row)
        })
        .collect()
}

fn column_index(letters: &str) -> Option<u32> {
    let letters = letters.trim().trim_start_matches('$').to_uppercase();
    if letters.is_empty() || letters.len() > 3 {
        return None;
    }
    let index = letters
        .bytes()
        .try_fold(0_u32, |sum, letter| letter.is_ascii_uppercase().then(|| sum * 26 + u32::from(letter - b'A') + 1))?;
    (index <= 16_384).then(|| index - 1)
}

/// `B7`, con o sin signos de dólar.
fn position(name: &str) -> Option<(u32, u32)> {
    let name = name.replace('$', "");
    let split = name.find(|c: char| c.is_ascii_digit())?;
    let row: u32 = name[split..].parse().ok()?;
    ((1..=1_048_576).contains(&row)).then_some(())?;
    Some((row - 1, column_index(&name[..split])?))
}

/// Formatos por columna: la letra, o el nombre que lleva en la cabecera.
fn column_formats(formats: &Json, header: Option<&Vec<Json>>) -> Result<BTreeMap<u32, String>> {
    let Some(map) = formats.as_object() else { return Ok(BTreeMap::new()) };
    let mut found = BTreeMap::new();
    for (key, format) in map {
        let named = header
            .and_then(|cells| cells.iter().position(|cell| cell.as_str().is_some_and(|text| text.trim().eq_ignore_ascii_case(key.trim()))))
            .map(|index| index as u32);
        let column = named.or_else(|| column_index(key)).with_context(|| {
            format!("En «formats», «{key}» no es ninguna columna. Usa su letra, por ejemplo {{\"C\":\"euro\"}}.")
        })?;
        found.insert(column, format.as_str().unwrap_or_default().to_string());
    }
    Ok(found)
}

// --------------------------------------------------------------- Creación ---

/// Tipo, título, columna de etiquetas y columnas de valores.
type ChartPlan = (ChartType, String, u32, Vec<u32>);

struct Plan {
    sheet: Sheet,
    header: bool,
    formats: BTreeMap<u32, String>,
    chart: Option<ChartPlan>,
}

fn is_total(sheet: &Sheet, row: u32) -> bool {
    sheet.cells.range((row, 0)..(row + 1, 0)).find_map(|(_, cell)| match &cell.value {
        Value::Text(text) => Some(text.trim().to_lowercase().starts_with("total")),
        _ => None,
    }) == Some(true)
}

fn chart(spec: &Json, header: Option<&Vec<Json>>, columns: u32) -> Result<Option<ChartPlan>> {
    if spec.is_null() {
        return Ok(None);
    }
    let kind = match spec["type"].as_str().unwrap_or("column").trim().to_lowercase().as_str() {
        "column" | "columnas" | "columna" => ChartType::Column,
        "bar" | "barras" => ChartType::Bar,
        "line" | "línea" | "linea" | "lineas" | "líneas" => ChartType::Line,
        "pie" | "tarta" | "circular" => ChartType::Pie,
        "area" | "área" => ChartType::Area,
        other => bail!("No conozco el gráfico «{other}». Usa column, bar, line, pie o area."),
    };
    let find = |key: &Json| -> Result<u32> {
        let key = key.as_str().context("En «chart», las columnas se indican con su letra.")?;
        header
            .and_then(|cells| cells.iter().position(|cell| cell.as_str().is_some_and(|text| text.trim().eq_ignore_ascii_case(key.trim()))))
            .map(|index| index as u32)
            .or_else(|| column_index(key))
            .filter(|column| *column < columns)
            .with_context(|| format!("En «chart», «{key}» no es una columna de la hoja."))
    };
    let labels = if spec["labels"].is_null() { 0 } else { find(&spec["labels"])? };
    let values = match &spec["values"] {
        Json::Array(list) => list.iter().map(find).collect::<Result<Vec<_>>>()?,
        Json::Null => vec![1],
        one => vec![find(one)?],
    };
    if values.is_empty() || values.iter().any(|column| *column >= columns) {
        bail!("El gráfico necesita una columna de valores.");
    }
    Ok(Some((kind, spec["title"].as_str().unwrap_or_default().trim().to_string(), labels, values)))
}

fn plan(args: &Json) -> Result<Vec<Plan>> {
    // Los modelos escriben las hojas de varias maneras y todas se entienden.
    let single;
    let mut written: Vec<(String, &Json)> = Vec::new();
    match &args["sheets"] {
        Json::Array(list) => {
            for sheet in list {
                written.push((sheet["name"].as_str().unwrap_or_default().into(), sheet));
            }
        }
        Json::Object(map) => written.extend(map.iter().map(|(name, sheet)| (name.clone(), sheet))),
        _ if args["rows"].is_array() => {
            single = args.clone();
            written.push((args["sheet"].as_str().or(args["name"].as_str()).unwrap_or_default().into(), &single));
        }
        _ => bail!("Faltan los datos: usa «sheets» con una lista de hojas, y en cada una «name» y «rows»."),
    }
    if written.is_empty() || written.len() > 100 {
        bail!("El libro necesita entre 1 y 100 hojas.");
    }
    let mut names: Vec<String> = Vec::new();
    for (name, _) in &written {
        names.push(sheet_name(name, &names));
    }
    let mut plans = Vec::new();
    for (index, (_, spec)) in written.iter().enumerate() {
        let rows = rows_of(if spec.is_array() { spec } else { &spec["rows"] })
            .with_context(|| format!("La hoja «{}» no está bien escrita.", names[index]))?;
        let texts = |row: &Vec<Json>| {
            let used = row.iter().filter(|cell| !cell.is_null() && cell.as_str() != Some(""));
            used.clone().count() > 1 && used.clone().all(|cell| cell.as_str().is_some_and(|text| !text.starts_with('=')))
        };
        let header = spec["header"].as_bool().unwrap_or_else(|| rows.len() > 1 && rows.first().is_some_and(|row| texts(row)));
        let head = rows.first().copied().filter(|_| header);
        let formats = column_formats(&spec["formats"], head)?;
        let mut sheet = Sheet { name: names[index].clone(), cells: BTreeMap::new() };
        for (row, cells) in rows.iter().enumerate() {
            for (column, value) in cells.iter().enumerate() {
                let (row, column) = (row as u32, column as u32);
                let mut made = match value {
                    // «2026» en una cabecera es un título, no una cantidad.
                    Json::String(text) if header && row == 0 && !text.starts_with('=') => {
                        Cell { value: Value::Text(text.clone()), ..Cell::default() }
                    }
                    value => cell(value, formats.get(&column).map(String::as_str), &names)
                        .with_context(|| format!("La celda {} no es válida.", name_of(row, column)))?,
                };
                made.bold = header && row == 0;
                if made.value != Value::Empty || made.formula.is_some() {
                    sheet.cells.insert((row, column), made);
                }
            }
        }
        let (height, width) = sheet.size();
        if height > 1 && is_total(&sheet, height - 1) {
            for (_, cell) in sheet.cells.range_mut((height - 1, 0)..) {
                cell.bold = true;
            }
        }
        // Una suma de euros sin formato propio también son euros.
        inherit_formats(&mut sheet, u32::from(header));
        let chart = chart(&spec["chart"], head, width)?;
        plans.push(Plan { sheet, header, formats, chart });
    }
    Ok(plans)
}

fn inherit_formats(sheet: &mut Sheet, first: u32) {
    let mut common: BTreeMap<u32, String> = BTreeMap::new();
    for ((row, column), cell) in &sheet.cells {
        if *row >= first && cell.formula.is_none() && matches!(cell.value, Value::Number(_)) && !cell.format.is_empty() {
            common.entry(*column).or_insert_with(|| cell.format.clone());
        }
    }
    for ((_, column), cell) in sheet.cells.iter_mut() {
        if cell.formula.is_some() && cell.format.is_empty() {
            cell.format = common.get(column).cloned().unwrap_or_default();
        }
    }
}

pub fn create(args: &Json) -> Result<Made> {
    let mut plans = plan(args)?;
    let mut sheets: Vec<Sheet> = plans.iter().map(|plan| plan.sheet.clone()).collect();
    let problems = evaluate(&mut sheets)?;
    for (plan, sheet) in plans.iter_mut().zip(sheets) {
        plan.sheet = sheet;
    }
    let mut book = Workbook::new();
    for plan in &plans {
        write_sheet(&mut book, plan).map_err(|error| anyhow!("No se pudo escribir la hoja «{}»: {error}", plan.sheet.name))?;
    }
    let bytes = book.save_to_buffer().context("no se pudo crear el libro de Excel")?;
    Ok(Made { bytes, notes: notes(problems) })
}

fn notes(problems: Vec<String>) -> Vec<String> {
    if problems.is_empty() {
        return Vec::new();
    }
    let extra = problems.len().saturating_sub(10);
    let mut text = format!("Hay fórmulas con error, corrígelas con edit_spreadsheet: {}", problems[..problems.len().min(10)].join("; "));
    if extra > 0 {
        text.push_str(&format!(" y {extra} más"));
    }
    vec![text + "."]
}

fn write_sheet(book: &mut Workbook, plan: &Plan) -> Result<(), rust_xlsxwriter::XlsxError> {
    let sheet = book.add_worksheet();
    sheet.set_name(&plan.sheet.name)?;
    let (rows, columns) = plan.sheet.size();
    let total = (rows > 1 && is_total(&plan.sheet, rows - 1)).then(|| rows - 1);
    let mut widths = vec![0_usize; columns as usize];
    for ((row, column), cell) in &plan.sheet.cells {
        let column = *column as u16;
        let mut format = Format::new();
        if !cell.format.is_empty() {
            format = format.set_num_format(&cell.format);
        }
        if plan.header && *row == 0 {
            format = format
                .set_bold()
                .set_font_color(Color::White)
                .set_background_color(Color::RGB(0x1F3864))
                .set_align(FormatAlign::VerticalCenter)
                .set_text_wrap();
        } else if cell.bold {
            format = format.set_bold();
        }
        if total == Some(*row) {
            format = format.set_border_top(FormatBorder::Thin);
        }
        let shown = super::sheet::shown(cell);
        let longest = shown.lines().map(|line| line.chars().count()).max().unwrap_or(0);
        if longest > 60 || shown.contains('\n') {
            format = format.set_text_wrap().set_align(FormatAlign::Top);
        }
        let width = &mut widths[usize::from(column)];
        *width = (*width).max(longest);
        if let Some(formula) = &cell.formula {
            let result = match &cell.value {
                Value::Number(number) | Value::Date(number) => number.to_string(),
                Value::Text(text) | Value::Error(text) => text.clone(),
                Value::Bool(flag) => if *flag { "TRUE" } else { "FALSE" }.into(),
                Value::Empty => String::new(),
            };
            let stored = Formula::new(for_file(formula)).set_result(result);
            let head = formula.split('(').next().unwrap_or_default().to_uppercase();
            if ["FILTER", "SORT", "SORTBY", "UNIQUE", "SEQUENCE"].contains(&head.as_str()) {
                sheet.write_dynamic_formula_with_format(*row, column, stored, &format)?;
            } else {
                sheet.write_formula_with_format(*row, column, stored, &format)?;
            }
            continue;
        }
        match &cell.value {
            Value::Number(number) | Value::Date(number) => sheet.write_number_with_format(*row, column, *number, &format)?,
            Value::Bool(flag) => sheet.write_boolean_with_format(*row, column, *flag, &format)?,
            Value::Text(text) | Value::Error(text) => sheet.write_string_with_format(*row, column, text, &format)?,
            Value::Empty => sheet,
        };
    }
    for (column, width) in widths.iter().enumerate() {
        // Con filtro, la flecha de la cabecera tapa las últimas letras.
        sheet.set_column_width(column as u16, (*width as f64 + 3.5).clamp(9.0, 62.0))?;
    }
    // Lo que se escriba después debajo sale ya con el formato de la columna.
    for (column, format) in &plan.formats {
        sheet.set_column_format(*column as u16, &Format::new().set_num_format(format_code(format)))?;
    }
    if plan.header {
        sheet.set_freeze_panes(1, 0)?;
        sheet.set_repeat_rows(0, 0)?;
        let last = total.unwrap_or(rows).saturating_sub(1);
        if last > 1 && columns > 1 {
            sheet.autofilter(0, 0, last, columns as u16 - 1)?;
        }
    }
    sheet.set_paper_size(9).set_print_fit_to_pages(1, 0);
    if columns > 7 {
        sheet.set_landscape();
    }
    if let Some((kind, title, labels, values)) = &plan.chart {
        let first = u32::from(plan.header);
        let last = total.unwrap_or(rows).saturating_sub(1);
        if last >= first {
            let name = plan.sheet.name.as_str();
            let mut chart = Chart::new(*kind);
            for column in values {
                let series = chart.add_series();
                series.set_categories((name, first, *labels as u16, last, *labels as u16));
                series.set_values((name, first, *column as u16, last, *column as u16));
                if plan.header {
                    series.set_name((name, 0, *column as u16));
                }
            }
            if !title.is_empty() {
                chart.title().set_name(title);
            }
            if values.len() == 1 && *kind != ChartType::Pie {
                chart.legend().set_hidden();
            }
            chart.set_width(620).set_height(340);
            sheet.insert_chart(1, columns as u16 + 1, &chart)?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- Cambios ---

/// Aplica los cambios que pide el modelo sin tocar nada más del libro.
pub fn edit(bytes: &[u8], args: &Json) -> Result<Made> {
    let mut sheets = load(bytes)?;
    let mut book = Book::open(bytes)?;
    let mut said = Vec::new();
    if let Some(spec) = args.get("add_sheet").filter(|spec| !spec.is_null()) {
        let used: Vec<String> = book.sheets.iter().map(|(name, _)| name.clone()).collect();
        let name = sheet_name(spec["name"].as_str().unwrap_or_default(), &used);
        book.add_sheet(&name)?;
        sheets.push(Sheet { name: name.clone(), cells: BTreeMap::new() });
        let rows = rows_of(&spec["rows"])?;
        let formats = column_formats(&spec["formats"], rows.first().copied())?;
        book.write_rows(&mut sheets, &name, 0, &rows, &formats, true)?;
        said.push(format!("Añadida la hoja «{name}»."));
    }
    let wanted = args["sheet"].as_str().map(str::trim).filter(|name| !name.is_empty());
    let name = match wanted {
        Some(wanted) => sheets
            .iter()
            .find(|sheet| sheet.name.to_lowercase() == wanted.to_lowercase())
            .map(|sheet| sheet.name.clone())
            .with_context(|| {
                let names: Vec<_> = sheets.iter().map(|sheet| format!("«{}»", sheet.name)).collect();
                format!("No hay ninguna hoja «{wanted}». Hojas: {}.", names.join(", "))
            })?,
        None => sheets.first().map(|sheet| sheet.name.clone()).context("El libro no tiene hojas.")?,
    };
    if let Some(cells) = args["cells"].as_object().filter(|cells| !cells.is_empty()) {
        let names: Vec<String> = sheets.iter().map(|sheet| sheet.name.clone()).collect();
        for (place, value) in cells {
            let at = position(place).with_context(|| format!("«{place}» no es una celda. Usa por ejemplo B3."))?;
            let made = cell(value, None, &names).with_context(|| format!("La celda {place} no es válida."))?;
            book.write_cell(&mut sheets, &name, at, made, None)?;
        }
        said.push(format!("Cambiadas {} celdas de «{name}».", cells.len()));
    }
    if !args["append"].is_null() {
        let rows = rows_of(&args["append"])?;
        if !rows.is_empty() {
            let sheet = sheets.iter().find(|sheet| sheet.name == name).context("falta la hoja")?;
            let end = sheet.size().0;
            // Los datos nuevos van antes del total, no debajo.
            let at = if end > 1 && is_total(sheet, end - 1) { end - 1 } else { end };
            if at < end {
                book.make_room(&mut sheets, &name, at, rows.len() as u32)?;
            }
            book.write_rows(&mut sheets, &name, at, &rows, &BTreeMap::new(), false)?;
            said.push(format!("Añadidas las filas {} a {} de «{name}».", at + 1, at as usize + rows.len()));
        }
    }
    if let Some(formats) = args["formats"].as_object().filter(|formats| !formats.is_empty()) {
        book.format(&mut sheets, &name, formats)?;
        said.push("Formatos aplicados.".into());
    }
    if said.is_empty() {
        bail!("No se ha indicado ningún cambio: usa «cells», «append», «formats» o «add_sheet».");
    }
    let problems = evaluate(&mut sheets)?;
    let bytes = book.finish(&sheets)?;
    said.extend(notes(problems));
    Ok(Made { bytes, notes: said })
}

/// Libro abierto pieza a pieza: solo se reescribe lo que cambia.
struct Book {
    package: Package,
    /// Nombre visible y pieza de cada hoja de datos.
    sheets: Vec<(String, String)>,
    open: BTreeMap<String, Document>,
    styles: Document,
    styles_part: String,
}

const WORKBOOK: &str = "xl/workbook.xml";

impl Book {
    fn open(bytes: &[u8]) -> Result<Self> {
        let package = Package::open(bytes)?;
        let workbook = package.xml(WORKBOOK)?.context("No es un libro de Excel válido.")?;
        if workbook.root.name != "workbook" {
            bail!("El libro usa una variante de Excel que Nova no sabe modificar. Crea uno nuevo.");
        }
        let relations = package.relations(WORKBOOK)?;
        let target = |id: &str| relations.iter().find(|(known, _, _)| known == id).map(|(_, _, target)| target.clone());
        let mut sheets = Vec::new();
        for sheet in workbook.root.find("sheets").into_iter().flat_map(Element::elements) {
            let part = sheet.attribute("r:id").and_then(|id| target(&id));
            if let (Some(name), Some(part)) = (sheet.attribute("name"), part) {
                sheets.push((name, part));
            }
        }
        let styles_part = relations
            .iter()
            .find(|(_, kind, _)| kind.ends_with("/styles"))
            .map(|(_, _, target)| target.clone())
            .context("Al libro le faltan los estilos.")?;
        let styles = package.xml(&styles_part)?.context("Al libro le faltan los estilos.")?;
        Ok(Self { package, sheets, open: BTreeMap::new(), styles, styles_part })
    }

    fn document(&mut self, name: &str) -> Result<&mut Document> {
        let part = self.part_of(name)?;
        if !self.open.contains_key(&part) {
            let mut document = self.package.xml(&part)?.context("Falta una hoja del libro.")?;
            if let Some(data) = document.root.find_mut("sheetData") {
                number_all(data);
            }
            self.open.insert(part.clone(), document);
        }
        self.open.get_mut(&part).context("Falta una hoja del libro.")
    }

    fn part_of(&self, name: &str) -> Result<String> {
        self.sheets.iter().find(|(known, _)| known == name).map(|(_, part)| part.clone()).context("Falta una hoja del libro.")
    }

    fn data(&mut self, name: &str) -> Result<&mut Element> {
        self.document(name)?.root.find_mut("sheetData").context("Una hoja del libro está dañada.")
    }

    fn add_sheet(&mut self, name: &str) -> Result<()> {
        let part = (1..)
            .map(|number| format!("xl/worksheets/sheet{number}.xml"))
            .find(|part| self.package.part(part).is_none())
            .context("sin nombres libres")?;
        let root = Element::new("worksheet")
            .with("xmlns", "http://schemas.openxmlformats.org/spreadsheetml/2006/main")
            .child(Element::new("sheetData"));
        self.package.put(&part, Document::new(root).to_bytes());
        self.package.declare(&part, SHEET_TYPE)?;
        let relative = part.trim_start_matches("xl/").to_string();
        let id = self.package.relate(WORKBOOK, "worksheet", &relative, false)?;
        let mut workbook = self.package.xml(WORKBOOK)?.context("No es un libro de Excel válido.")?;
        workbook.root.set("xmlns:r", super::OFFICE_RELATIONS);
        let list = workbook.root.find_mut("sheets").context("No es un libro de Excel válido.")?;
        let number = list.elements().filter_map(|sheet| sheet.attribute("sheetId")?.parse::<u32>().ok()).max().unwrap_or(0) + 1;
        let entry = Element::new("sheet").with("name", name).with("sheetId", number.to_string()).with("r:id", id);
        list.children.push(Node::Element(entry));
        self.package.put(WORKBOOK, workbook.to_bytes());
        self.sheets.push((name.into(), part));
        Ok(())
    }

    fn write_rows(
        &mut self,
        sheets: &mut [Sheet],
        name: &str,
        first: u32,
        rows: &[&Vec<Json>],
        formats: &BTreeMap<u32, String>,
        header: bool,
    ) -> Result<()> {
        let names: Vec<String> = sheets.iter().map(|sheet| sheet.name.clone()).collect();
        // La fila de encima presta su aspecto a las nuevas, salvo si es la cabecera.
        let model = (!header && first > 1).then(|| first - 1);
        for (index, cells) in rows.iter().enumerate() {
            for (column, value) in cells.iter().enumerate() {
                let at = (first + index as u32, column as u32);
                let mut made = cell(value, formats.get(&at.1).map(String::as_str), &names)
                    .with_context(|| format!("La celda {} no es válida.", name_of(at.0, at.1)))?;
                made.bold = header && index == 0;
                self.write_cell(sheets, name, at, made, model)?;
            }
        }
        Ok(())
    }

    /// Escribe una celda. Conserva su aspecto o copia el de la fila `model`.
    fn write_cell(&mut self, sheets: &mut [Sheet], name: &str, at: (u32, u32), made: Cell, model: Option<u32>) -> Result<()> {
        let sheet = sheets.iter_mut().find(|sheet| sheet.name == name).context("falta la hoja")?;
        let before = sheet.cells.get(&at).or_else(|| sheet.cells.get(&(model?, at.1))).cloned();
        let data = self.data(name)?;
        let style = existing_style(data, at).or_else(|| existing_style(data, (model?, at.1)));
        let mut made = made;
        let known = before.as_ref().map(|cell| cell.format.clone()).unwrap_or_default();
        // El formato de antes vale si sirve para lo que hay ahora.
        let fits = match made.value {
            Value::Date(_) => is_date(&known),
            Value::Number(_) if !known.is_empty() => !is_date(&known) || made.format.is_empty(),
            _ => made.format.is_empty() || !known.is_empty(),
        };
        let style = if fits && style.is_some() {
            made.format = known;
            made.bold = before.is_some_and(|cell| cell.bold);
            style
        } else if made.format.is_empty() && !made.bold {
            style
        } else {
            Some(self.style(style.unwrap_or(0), Some(&made.format).filter(|format| !format.is_empty()), made.bold)?)
        };
        if let (Value::Number(number), true) = (&made.value, is_date(&made.format)) {
            made.value = Value::Date(*number);
        }
        put_cell(self.data(name)?, at, &made, style);
        let empty = made.value == Value::Empty && made.formula.is_none();
        let sheet = sheets.iter_mut().find(|sheet| sheet.name == name).context("falta la hoja")?;
        if empty {
            sheet.cells.remove(&at);
        } else {
            sheet.cells.insert(at, made);
        }
        Ok(())
    }

    fn format(&mut self, sheets: &mut [Sheet], name: &str, formats: &serde_json::Map<String, Json>) -> Result<()> {
        for (key, format) in formats {
            let code = format_code(format.as_str().unwrap_or_default());
            let index = sheets.iter().position(|sheet| sheet.name == name).context("falta la hoja")?;
            let sheet = &sheets[index];
            // Una columna entera, una celda o un rango.
            let (from, to) = match key.split_once(':') {
                Some((from, to)) if position(from).is_some() => {
                    (position(from).context("rango no válido")?, position(to).context("rango no válido")?)
                }
                None if position(key).is_some() => {
                    let at = position(key).context("celda no válida")?;
                    (at, at)
                }
                _ => {
                    let letters = key.split(':').next().unwrap_or_default();
                    let column = column_index(letters)
                        .with_context(|| format!("En «formats», «{key}» no es una columna ni una celda."))?;
                    ((0, column), (sheet.size().0, column))
                }
            };
            let places: Vec<(u32, u32)> = sheet
                .cells
                .iter()
                .filter(|((row, column), cell)| {
                    (from.0..=to.0).contains(row) && (from.1..=to.1).contains(column) && !matches!(cell.value, Value::Text(_))
                })
                .map(|(at, _)| *at)
                .collect();
            for at in places {
                let current = existing_style(self.data(name)?, at).unwrap_or(0);
                let style = self.style(current, Some(&code), false)?;
                let cell = sheets[index].cells.entry(at).or_default();
                cell.format.clone_from(&code);
                cell.value = match std::mem::take(&mut cell.value) {
                    Value::Number(number) if is_date(&code) => Value::Date(number),
                    Value::Date(number) if !is_date(&code) => Value::Number(number),
                    other => other,
                };
                put_cell(self.data(name)?, at, &sheets[index].cells[&at], Some(style));
            }
        }
        Ok(())
    }

    /// Estilo igual que `base` con otro formato numérico o en negrita.
    fn style(&mut self, base: u32, format: Option<&String>, bold: bool) -> Result<u32> {
        let root = &mut self.styles.root;
        let mut wanted = root
            .find("cellXfs")
            .context("Los estilos del libro están dañados.")?
            .elements()
            .nth(base as usize)
            .cloned()
            .unwrap_or_else(|| Element::new("xf"));
        if let Some(code) = format {
            let id = number_format(root, code);
            wanted.set("numFmtId", id.to_string());
            wanted.set("applyNumberFormat", "1");
        }
        if bold {
            let fonts = root.find_mut("fonts").context("Los estilos del libro están dañados.")?;
            let current = wanted.attribute("fontId").and_then(|id| id.parse().ok()).unwrap_or(0);
            let mut font = fonts.elements().nth(current).cloned().unwrap_or_else(|| Element::new("font"));
            if font.find("b").is_none() {
                font.children.insert(0, Node::Element(Element::new("b")));
                let id = push_unique(fonts, font);
                wanted.set("fontId", id.to_string());
                wanted.set("applyFont", "1");
            }
        }
        Ok(push_unique(root.find_mut("cellXfs").context("Los estilos del libro están dañados.")?, wanted))
    }

    /// Baja las filas desde `at` y corrige todo lo que apuntaba a ellas.
    fn make_room(&mut self, sheets: &mut [Sheet], name: &str, at: u32, rows: u32) -> Result<()> {
        let part = self.part_of(name)?;
        let relations = self.package.relations(&part)?;
        if relations.iter().any(|(_, kind, _)| kind.ends_with("/table") || kind.ends_with("/pivotTable")) {
            bail!(
                "La hoja «{name}» tiene una tabla de Excel con total y Nova no puede abrirle hueco sin estropearla. \
                 Escribe las filas con «cells» o crea un libro nuevo."
            );
        }
        let shift = Shift { sheet: name.to_lowercase(), at, rows };
        // Las fórmulas compartidas dependen de su sitio: antes se escriben enteras.
        let all: Vec<String> = sheets.iter().map(|sheet| sheet.name.clone()).collect();
        for sheet in sheets.iter_mut() {
            let own = sheet.name.to_lowercase() == shift.sheet;
            let moved: BTreeMap<(u32, u32), Cell> = std::mem::take(&mut sheet.cells)
                .into_iter()
                .map(|((row, column), mut cell)| {
                    // La suma de justo debajo debe incluir las filas nuevas.
                    let grow = own && row >= at;
                    cell.formula = cell.formula.map(|formula| shift.formula(&formula, own, grow));
                    ((if own && row >= at { row + rows } else { row }, column), cell)
                })
                .collect();
            sheet.cells = moved;
        }
        for sheet in &all {
            let own = sheet.to_lowercase() == shift.sheet;
            let cells = &sheets.iter().find(|known| known.name == *sheet).context("falta la hoja")?.cells;
            let document = self.document(sheet)?;
            let data = document.root.find_mut("sheetData").context("Una hoja del libro está dañada.")?;
            shift.data(data, cells, own);
            for element in document.root.elements_mut().filter(|element| element.name != "sheetData") {
                shift.references(element, own);
            }
        }
        let mut workbook = self.package.xml(WORKBOOK)?.context("No es un libro de Excel válido.")?;
        if let Some(names) = workbook.root.find_mut("definedNames") {
            for name in names.elements_mut() {
                name.set_text(&shift.formula(&name.text(), false, false));
            }
            self.package.put(WORKBOOK, workbook.to_bytes());
        }
        let charts: Vec<String> =
            self.package.names().filter(|part| part.starts_with("xl/charts/chart")).map(str::to_string).collect();
        for part in charts {
            let Some(mut chart) = self.package.xml(&part)? else { continue };
            shift.chart(&mut chart.root);
            self.package.put(&part, chart.to_bytes());
        }
        Ok(())
    }

    fn finish(mut self, sheets: &[Sheet]) -> Result<Vec<u8>> {
        // Un cambio puede alterar fórmulas de cualquier hoja.
        for sheet in sheets.iter().filter(|sheet| sheet.cells.values().any(|cell| cell.formula.is_some())) {
            let data = self.data(&sheet.name)?;
            for row in data.elements_mut() {
                for cell in row.elements_mut().filter(|cell| cell.find("f").is_some()) {
                    let Some(at) = cell.attribute("r").and_then(|name| position(&name)) else { continue };
                    if let Some(known) = sheet.cells.get(&at) {
                        put_value(cell, &known.value, true);
                    }
                }
            }
        }
        for (name, _) in self.sheets.clone() {
            if let Some(size) = sheets.iter().find(|sheet| sheet.name == name).map(Sheet::size) {
                let part = self.part_of(&name)?;
                if let Some(dimension) = self.open.get_mut(&part).and_then(|document| document.root.find_mut("dimension")) {
                    dimension.set("ref", format!("A1:{}", name_of(size.0.max(1) - 1, size.1.max(1) - 1)));
                }
            }
        }
        for (part, document) in std::mem::take(&mut self.open) {
            self.package.put(&part, document.to_bytes());
        }
        self.package.put(&self.styles_part, self.styles.to_bytes());
        self.forget_calculation()?;
        self.package.to_bytes()
    }

    /// Excel guarda el orden de cálculo aparte: si ya no cuadra, avisa de que
    /// el archivo está dañado. Sin él, lo rehace al abrir.
    fn forget_calculation(&mut self) -> Result<()> {
        let chain = self.package.relations(WORKBOOK)?.into_iter().find(|(_, kind, _)| kind.ends_with("/calcChain"));
        if let Some((id, _, part)) = chain {
            self.package.remove(&part);
            self.package.unrelate(WORKBOOK, &id)?;
            self.package.undeclare(&part)?;
        }
        let mut workbook = self.package.xml(WORKBOOK)?.context("No es un libro de Excel válido.")?;
        match workbook.root.find_mut("calcPr") {
            Some(calculation) => calculation.set("fullCalcOnLoad", "1"),
            None => {
                let after = ["definedNames", "externalReferences", "functionGroups", "sheets"];
                let at = after
                    .iter()
                    .find_map(|name| {
                        workbook.root.children.iter().position(|node| matches!(node, Node::Element(e) if e.name == *name))
                    })
                    .map_or(workbook.root.children.len(), |at| at + 1);
                let calculation = Element::new("calcPr").with("fullCalcOnLoad", "1");
                workbook.root.children.insert(at, Node::Element(calculation));
            }
        }
        self.package.put(WORKBOOK, workbook.to_bytes());
        Ok(())
    }
}

/// Añade un elemento a una lista con contador, o devuelve el que ya había.
fn push_unique(list: &mut Element, element: Element) -> u32 {
    let known = list.elements().position(|other| *other == element);
    let index = known.unwrap_or_else(|| {
        list.children.push(Node::Element(element));
        list.elements().count() - 1
    });
    list.set("count", list.elements().count().to_string());
    index as u32
}

fn number_format(styles: &mut Element, code: &str) -> u32 {
    if code.is_empty() {
        return 0;
    }
    if code == "@" {
        return 49;
    }
    if styles.find("numFmts").is_none() {
        styles.children.insert(0, Node::Element(Element::new("numFmts")));
    }
    let Some(list) = styles.find_mut("numFmts") else { return 0 };
    let known = list
        .elements()
        .find(|format| format.attribute("formatCode").as_deref() == Some(code))
        .and_then(|format| format.attribute("numFmtId")?.parse().ok());
    known.unwrap_or_else(|| {
        // Los números por debajo de 164 son los que Excel trae de serie.
        let id = list.elements().filter_map(|format| format.attribute("numFmtId")?.parse().ok()).max().unwrap_or(163).max(163) + 1;
        list.children.push(Node::Element(Element::new("numFmt").with("numFmtId", id.to_string()).with("formatCode", code)));
        list.set("count", list.elements().count().to_string());
        id
    })
}

fn row_number(row: &Element) -> Option<u32> {
    row.attribute("r")?.parse::<u32>().ok()?.checked_sub(1)
}

/// Deja las filas ordenadas y con número, que es opcional: sin eso no se
/// pueden encontrar ni colocar otras en medio.
fn number_all(data: &mut Element) {
    data.children.retain(|node| matches!(node, Node::Element(_)));
    let mut next = 0;
    for row in data.elements_mut().filter(|row| row.name == "row") {
        let index = row_number(row).unwrap_or(next);
        next = index + 1;
        row.set("r", (index + 1).to_string());
        let mut column = 0;
        for cell in row.elements_mut().filter(|cell| cell.name == "c") {
            let at = cell.attribute("r").and_then(|name| position(&name)).map_or(column, |(_, column)| column);
            column = at + 1;
            cell.set("r", name_of(index, at));
        }
    }
    data.children.sort_by_key(node_row);
}

fn node_row(node: &Node) -> u32 {
    match node {
        Node::Element(row) => row_number(row).unwrap_or(u32::MAX),
        _ => u32::MAX,
    }
}

fn existing_style(data: &Element, (row, column): (u32, u32)) -> Option<u32> {
    let name = name_of(row, column);
    let at = data.children.binary_search_by_key(&row, node_row).ok()?;
    let Node::Element(line) = &data.children[at] else { return None };
    line.elements()
        .find(|cell| cell.attribute("r").as_deref() == Some(&name))?
        .attribute("s")?
        .parse()
        .ok()
}

fn put_value(cell: &mut Element, value: &Value, formula: bool) {
    cell.remove("v");
    cell.remove("is");
    cell.unset("t");
    let (kind, text) = match value {
        Value::Empty => return,
        Value::Number(number) | Value::Date(number) => (None, number.to_string()),
        Value::Bool(flag) => (Some("b"), if *flag { "1" } else { "0" }.to_string()),
        Value::Error(error) => (Some("e"), error.clone()),
        Value::Text(text) if formula => (Some("str"), text.clone()),
        Value::Text(text) => {
            cell.set("t", "inlineStr");
            let text = Element::new("t").with("xml:space", "preserve").containing(text);
            cell.children.push(Node::Element(Element::new("is").child(text)));
            return;
        }
    };
    if let Some(kind) = kind {
        cell.set("t", kind);
    }
    let value = Element::new("v").containing(&text);
    let at = cell.children.iter().position(|node| matches!(node, Node::Element(e) if e.name == "f")).map_or(0, |at| at + 1);
    cell.children.insert(at, Node::Element(value));
}

fn put_cell(data: &mut Element, (row, column): (u32, u32), made: &Cell, style: Option<u32>) {
    let at = data.children.binary_search_by_key(&row, node_row).unwrap_or_else(|at| {
        data.children.insert(at, Node::Element(Element::new("row").with("r", (row + 1).to_string())));
        at
    });
    let Node::Element(line) = &mut data.children[at] else { return };
    // Solo es una pista para Excel y ahora podría mentir.
    line.unset("spans");
    let name = name_of(row, column);
    let mut cell = Element::new("c").with("r", &name);
    if let Some(style) = style {
        cell.set("s", style.to_string());
    }
    if let Some(formula) = &made.formula {
        cell.children.push(Node::Element(Element::new("f").containing(&for_file(formula))));
    }
    put_value(&mut cell, &made.value, made.formula.is_some());
    let column_of = |node: &Node| match node {
        Node::Element(e) => e.attribute("r").and_then(|name| position(&name)).map(|(_, column)| column),
        _ => None,
    };
    let place = line.children.iter().position(|node| column_of(node).is_some_and(|other| other >= column));
    match place {
        Some(at) if column_of(&line.children[at]) == Some(column) => line.children[at] = Node::Element(cell),
        Some(at) => line.children.insert(at, Node::Element(cell)),
        None => line.children.push(Node::Element(cell)),
    }
}

// ----------------------------------------------------------- Abrir hueco ---

static REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?x)
        "(?:[^"]|"")*"                                      # un texto: no se toca
        | (?P<sheet>(?:'(?:[^']|'')+'|[\p{L}_][\p{L}\p{N}_.]*)!)?
          (?P<c1>\$?[A-Za-z]{1,3})(?P<r1>\$?\d{1,7})
          (?: : (?P<c2>\$?[A-Za-z]{1,3})(?P<r2>\$?\d{1,7}) )?
        | [\p{L}_][\p{L}\p{N}_.]*                           # nombres y funciones
        "#,
    )
    .expect("patrón fijo y probado")
});

struct Shift {
    /// En minúsculas.
    sheet: String,
    at: u32,
    rows: u32,
}

impl Shift {
    fn row(&self, text: &str) -> Option<u32> {
        text.trim_start_matches('$').parse::<u32>().ok()?.checked_sub(1)
    }

    fn moved(&self, text: &str) -> String {
        let fixed = if text.starts_with('$') { "$" } else { "" };
        match self.row(text) {
            Some(row) if row >= self.at => format!("{fixed}{}", row + 1 + self.rows),
            _ => text.into(),
        }
    }

    /// `own`: la fórmula está en la hoja que cambia. `grow`: los rangos que
    /// acaban justo encima del hueco lo incluyen.
    fn formula(&self, formula: &str, own: bool, grow: bool) -> String {
        let mut out = String::with_capacity(formula.len() + 8);
        let mut last = 0;
        for found in REFERENCE.captures_iter(formula) {
            let Some(whole) = found.get(0) else { continue };
            out.push_str(&formula[last..whole.start()]);
            last = whole.end();
            // «LOG10(» y «A1B» parecen celdas, pero no lo son.
            let next = formula[whole.end()..].chars().next();
            let (Some(c1), Some(r1)) = (found.name("c1"), found.name("r1")) else {
                out.push_str(whole.as_str());
                continue;
            };
            let sheet = found.name("sheet").map_or("", |sheet| sheet.as_str());
            let here = if sheet.is_empty() {
                own
            } else {
                sheet.trim_end_matches('!').trim_matches('\'').replace("''", "'").to_lowercase() == self.sheet
            };
            if !here || next.is_some_and(|c| c == '(' || c == '_' || c.is_alphanumeric()) {
                out.push_str(whole.as_str());
                continue;
            }
            out.push_str(sheet);
            out.push_str(c1.as_str());
            out.push_str(&self.moved(r1.as_str()));
            if let (Some(c2), Some(r2)) = (found.name("c2"), found.name("r2")) {
                out.push(':');
                out.push_str(c2.as_str());
                match self.row(r2.as_str()) {
                    Some(row) if grow && row + 1 == self.at => {
                        let fixed = if r2.as_str().starts_with('$') { "$" } else { "" };
                        out.push_str(&format!("{fixed}{}", row + 1 + self.rows));
                    }
                    _ => out.push_str(&self.moved(r2.as_str())),
                }
            }
        }
        out.push_str(&formula[last..]);
        out
    }

    fn data(&self, data: &mut Element, cells: &BTreeMap<(u32, u32), Cell>, own: bool) {
        for row in data.elements_mut().filter(|row| row.name == "row") {
            let index = row_number(row).unwrap_or(0);
            let index = if own && index >= self.at { index + self.rows } else { index };
            row.set("r", (index + 1).to_string());
            for cell in row.elements_mut().filter(|cell| cell.name == "c") {
                let Some((_, column)) = cell.attribute("r").and_then(|name| position(&name)) else { continue };
                cell.set("r", name_of(index, column));
                let known = cells.get(&(index, column)).and_then(|cell| cell.formula.as_ref());
                if let (Some(formula), Some(known)) = (cell.find_mut("f"), known) {
                    let array = formula.attribute("t").as_deref() == Some("array");
                    let range = formula.attribute("ref").map(|range| self.formula(&range, own, false));
                    *formula = Element::new("f").containing(&for_file(known));
                    if let (true, Some(range)) = (array, range) {
                        formula.set("t", "array");
                        formula.set("ref", range);
                    }
                }
            }
        }
    }

    /// Celdas combinadas, formatos condicionales, validaciones, filtros…
    fn references(&self, element: &mut Element, own: bool) {
        for name in ["ref", "sqref", "activeCell", "topLeftCell"] {
            if let Some(value) = element.attribute(name).filter(|_| own) {
                // Un formato que llega hasta el total cubre también lo nuevo.
                element.set(name, self.formula(&value, true, value.contains(':')));
            }
        }
        if matches!(element.name.as_str(), "formula" | "formula1" | "formula2" | "xm:f") {
            element.set_text(&self.formula(&element.text(), own, false));
        } else if element.name == "xm:sqref" && own {
            element.set_text(&self.formula(&element.text(), true, true));
        }
        element.elements_mut().for_each(|child| self.references(child, own));
    }

    fn chart(&self, element: &mut Element) {
        if element.name == "c:f" {
            element.set_text(&self.formula(&element.text(), false, true));
        }
        element.elements_mut().for_each(|child| self.chart(child));
    }
}

/// Tablas de un texto en Markdown, cada una en su hoja.
/// Quien escribe la tabla en Markdown no ve las letras ni los números de Excel
/// y se equivoca de rango. Una suma en la última fila, la del total, suma
/// todas las filas de su propia columna.
fn right_totals(rows: &mut [Vec<String>]) {
    static SUM: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^=\s*(?:SUMA?)\s*\(\s*(?:\$?[A-Z]{1,3}\$?\d+\s*(?::\s*\$?[A-Z]{1,3}\$?\d+)?)?\s*\)$")
            .expect("patrón fijo y probado")
    });
    let Some((last, above)) = rows.split_last_mut() else { return };
    let total = |row: &[String]| {
        row.iter().find(|cell| !cell.trim().is_empty()).is_some_and(|cell| cell.trim().to_lowercase().starts_with("total"))
    };
    // Con totales intermedios, sumarlo todo contaría dos veces.
    if above.len() < 2 || !total(last) || above.iter().skip(1).any(|row| total(row)) {
        return;
    }
    for (column, cell) in last.iter_mut().enumerate() {
        let numbers = above.iter().skip(1).any(|row| {
            row.get(column).is_some_and(|value| value.starts_with('=') || value.chars().any(|c| c.is_ascii_digit()))
        });
        if numbers && SUM.is_match(cell.trim()) {
            let letter = column_name(column as u32);
            *cell = format!("=SUM({letter}2:{letter}{})", above.len());
        }
    }
}

pub fn from_markdown(content: &str, title: &str) -> Result<Made> {
    use super::markdown::{parse, plain, Block};
    let mut sheets = Vec::new();
    let mut heading = title.to_string();
    for block in parse(content) {
        match block {
            Block::Heading { spans, .. } => heading = plain(&spans),
            Block::Table { rows, .. } => {
                let mut rows: Vec<Vec<String>> = rows.iter().map(|row| row.iter().map(|cell| plain(cell)).collect()).collect();
                right_totals(&mut rows);
                sheets.push(serde_json::json!({ "name": heading, "rows": rows, "header": true }));
            }
            _ => {}
        }
    }
    if sheets.is_empty() {
        bail!("El documento «{}» no tiene ninguna tabla que pasar a Excel.", shorten(title));
    }
    create(&serde_json::json!({ "sheets": sheets }))
}

/// Última columna de una hoja, para describirla.
pub fn range(sheet: &Sheet) -> String {
    let (rows, columns) = sheet.size();
    if rows == 0 { "vacía".into() } else { format!("A1:{}{}", column_name(columns - 1), rows) }
}

#[cfg(test)]
mod tests {
    use super::super::sheet;
    use super::*;
    use serde_json::json;

    fn value(sheets: &[Sheet], sheet: usize, place: &str) -> Value {
        sheets[sheet].cells.get(&position(place).unwrap()).map(|cell| cell.value.clone()).unwrap_or_default()
    }

    fn expenses() -> Made {
        create(&json!({ "sheets": [
            { "name": "Gastos", "rows": [
                ["Concepto", "Fecha", "Importe"],
                ["Luz", "2026-12-01", 50.5],
                ["Agua", "05/12/2026", "1.234,50 €"],
                ["Total", "", "=SUMA(C2:C3)"]
            ], "formats": { "Importe": "euro" }, "chart": { "type": "pie", "values": "C" } },
            { "name": "Resumen", "rows": [["Gasto total", "=Gastos!C4"], ["Media", "=PROMEDIO(Gastos!C2:C3)"]] }
        ] }))
        .unwrap()
    }

    #[test]
    fn a_new_book_is_calculated_and_formatted() {
        let made = expenses();
        assert!(made.notes.is_empty(), "{:?}", made.notes);
        let sheets = load(&made.bytes).unwrap();
        assert_eq!(value(&sheets, 0, "C4"), Value::Number(1285.0));
        assert_eq!(value(&sheets, 1, "B1"), Value::Number(1285.0));
        assert_eq!(value(&sheets, 0, "B3"), Value::Date(46_361.0));
        let total = &sheets[0].cells[&(3, 2)];
        assert_eq!((total.formula.as_deref(), sheet::shown(total).as_str()), (Some("SUM(C2:C3)"), "1.285,00 €"));
        assert!(total.bold);
    }

    #[test]
    fn texts_that_are_numbers_are_told_apart_from_codes() {
        let number = |text: &str| recognise(text).map(|(value, _)| value);
        assert_eq!(number("50,5"), Some(Value::Number(50.5)));
        assert_eq!(number("1.234 €"), Some(Value::Number(1234.0)));
        assert_eq!(number("$1,234.50"), Some(Value::Number(1234.5)));
        assert_eq!(number("21%"), Some(Value::Number(0.21)));
        assert_eq!(number("-3"), Some(Value::Number(-3.0)));
        assert_eq!(number("1.5"), Some(Value::Number(1.5)));
        for text in ["00123", "612345678", "+34 612", "1.2.3", "2026-13-40", "28/2", "A1", "-", "192.168.1.1"] {
            assert_eq!(number(text), None, "{text}");
        }
    }

    #[test]
    fn simple_and_wrong_shapes_are_handled() {
        for args in [json!({ "rows": [["a", 1]] }), json!({ "sheets": { "Uno": [["a", 1]] } }), json!({ "sheets": { "Uno": { "rows": [["a"]] } } })] {
            create(&args).unwrap();
        }
        for (args, message) in [
            (json!({}), "Faltan los datos"),
            (json!({ "rows": ["a"] }), "lista de celdas"),
            (json!({ "rows": [["a", "b"], [1, 2]], "formats": { "Precio": "euro" } }), "no es ninguna columna"),
            (json!({ "rows": [["a", "b"], [1, 2]], "chart": { "type": "3d" } }), "gráfico"),
        ] {
            assert!(format!("{:#}", create(&args).err().unwrap()).contains(message), "{message}");
        }
        let names = [sheet_name("a/b", &[]), sheet_name("GASTOS", &["Gastos".into()]), sheet_name(&"x".repeat(40), &[])];
        assert_eq!(names, ["a b".to_string(), "GASTOS 2".into(), "x".repeat(27)]);
    }

    #[test]
    fn failing_formulas_are_reported() {
        let made = create(&json!({ "rows": [["a", "=1/0"], ["b", "=NOEXISTE(1)"]] })).unwrap();
        assert!(made.notes[0].contains("Hoja!B1: #DIV/0!") && made.notes[0].contains("Hoja!B2"), "{:?}", made.notes);
    }

    #[test]
    fn new_rows_go_above_the_total_and_everything_follows() {
        let made = edit(&expenses().bytes, &json!({ "sheet": "gastos", "append": [["Gas", "2026-12-20", 100], ["Internet", null, 15]] }))
            .unwrap();
        let sheets = load(&made.bytes).unwrap();
        assert_eq!(value(&sheets, 0, "A6"), Value::Text("Total".into()));
        assert_eq!(sheets[0].cells[&(5, 2)].formula.as_deref(), Some("SUM(C2:C5)"));
        assert_eq!(value(&sheets, 0, "C6"), Value::Number(1400.0));
        assert_eq!(sheets[1].cells[&(0, 1)].formula.as_deref(), Some("Gastos!C6"));
        assert_eq!(value(&sheets, 1, "B1"), Value::Number(1400.0));
        // Las filas nuevas se ven como las de encima.
        assert_eq!(sheet::shown(&sheets[0].cells[&(3, 2)]), "100,00 €");
        assert_eq!(sheet::shown(&sheets[0].cells[&(3, 1)]), "20/12/2026");
    }

    #[test]
    fn cells_change_and_the_rest_stays() {
        let before = expenses().bytes;
        let made = edit(&before, &json!({ "cells": { "C2": 60, "D9": "nota", "B2": "2026-12-02" } })).unwrap();
        let sheets = load(&made.bytes).unwrap();
        assert_eq!(value(&sheets, 0, "C4"), Value::Number(1294.5));
        assert_eq!(sheet::shown(&sheets[0].cells[&(1, 2)]), "60,00 €");
        assert_eq!(sheet::shown(&sheets[0].cells[&(1, 1)]), "02/12/2026");
        assert_eq!(value(&sheets, 0, "D9"), Value::Text("nota".into()));
        let package = Package::open(&made.bytes).unwrap();
        assert!(package.names().any(|name| name.starts_with("xl/charts/")));
        assert!(edit(&before, &json!({ "sheet": "Otra", "cells": { "A1": 1 } })).err().unwrap().to_string().contains("Gastos"));
        assert!(edit(&before, &json!({})).is_err());
    }

    #[test]
    fn sheets_and_formats_are_added() {
        let made = edit(
            &expenses().bytes,
            &json!({ "add_sheet": { "name": "Notas", "rows": [["Día", "Gasto"], ["2026-12-24", "=Gastos!C4*2"]] }, "formats": { "C": "decimal" } }),
        )
        .unwrap();
        let sheets = load(&made.bytes).unwrap();
        assert_eq!(value(&sheets, 2, "B2"), Value::Number(2570.0));
        assert_eq!(sheet::shown(&sheets[2].cells[&(1, 0)]), "24/12/2026");
        assert!(sheets[2].cells[&(0, 0)].bold);
        assert_eq!(sheet::shown(&sheets[0].cells[&(2, 2)]), "1.234,50");
    }

    #[test]
    fn only_real_references_move() {
        let shift = Shift { sheet: "mis gastos".into(), at: 4, rows: 2 };
        for (before, own, grow, after) in [
            ("SUM(A1:A4)+A5", true, true, "SUM(A1:A6)+A7"),
            ("SUM(A1:A4)+$A$5", true, false, "SUM(A1:A4)+$A$7"),
            ("LOG10(A9)&\"A9\"&Otra!A9", true, false, "LOG10(A11)&\"A9\"&Otra!A9"),
            ("'Mis gastos'!B$5:C9*A9", false, false, "'Mis gastos'!B$7:C11*A9"),
            ("IVA5_X+B5", true, false, "IVA5_X+B7"),
            ("SUM(A:A)", true, false, "SUM(A:A)"),
        ] {
            assert_eq!(shift.formula(before, own, grow), after);
        }
    }

    #[test]
    fn tables_of_a_text_become_sheets() {
        let made = from_markdown("# Viaje\n\n| Día | Coste |\n|---|---|\n| 1 | 20 € |\n| 2 | 30 € |", "x").unwrap();
        let sheets = load(&made.bytes).unwrap();
        assert_eq!((sheets[0].name.as_str(), value(&sheets, 0, "B3")), ("Viaje", Value::Number(30.0)));
        assert!(from_markdown("sin tablas", "x").is_err());
    }

    #[test]
    fn totals_written_in_markdown_add_their_own_column() {
        let table = "| Fecha | Concepto | Importe |\n|---|---|--:|\n| 2026-12-20 | Luz | 150 |\n| 2026-12-21 | Gas | 65 |\n";
        for formula in ["=SUM(B2:B3)", "=SUM(D2:D3)", "=SUM(C2:C2)", "=SUMA(C1:C4)", "=SUM(C2:C3)"] {
            let made = from_markdown(&format!("# Gastos\n\n{table}| Total | | {formula} |"), "t").unwrap();
            let sheets = load(&made.bytes).unwrap();
            assert_eq!(sheets[0].cells[&(3, 2)].value, Value::Number(215.0), "{formula}");
        }
    }
}
