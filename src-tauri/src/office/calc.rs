//! Cálculo de fórmulas. Sin él, el archivo enseñaría ceros en la vista previa
//! del iPhone, que no calcula, y Nova no sabría si una fórmula falla.

use super::sheet::{Sheet, Value};
use anyhow::{anyhow, Result};
use ironcalc_base::cell::CellValue;
use ironcalc_base::Model;

/// Con más celdas, calcular tardaría demasiado: lo hará Excel al abrirlo.
pub const MAX_CELLS: usize = 300_000;

fn failed(error: String) -> anyhow::Error {
    anyhow!("no se pudo calcular la hoja: {error}")
}

/// El motor no entiende la fórmula: ni bien escrita ni con ese nombre.
fn unknown(value: &CellValue) -> bool {
    matches!(value, CellValue::String(text) if matches!(text.as_str(), "#ERROR!" | "#NAME?" | "#¿NOMBRE?" | "#N/IMPL!"))
}

/// Cambia las comas por puntos y comas, o al revés, fuera de los textos.
fn swap_separators(formula: &str, from: char, to: char) -> String {
    let mut quoted = false;
    formula
        .chars()
        .map(|character| {
            if character == '"' {
                quoted = !quoted;
            }
            if character == from && !quoted { to } else { character }
        })
        .collect()
}

/// Excel guarda las fórmulas en inglés y con comas, pero los modelos escriben
/// a menudo `=SUMA(A1;B1)`. Devuelve la fórmula sin el signo igual.
pub fn canonical(formula: &str, sheets: &[String]) -> String {
    let formula = formula.trim().trim_start_matches('=').trim();
    let formula = formula.replace("_xlfn.", "").replace("_xlws.", "");
    let attempt = |text: &str, language: &str| -> Option<String> {
        let mut model = Model::new_empty("nova", language, "UTC", language).ok()?;
        for (index, name) in sheets.iter().enumerate() {
            match index {
                0 => model.rename_sheet_by_index(0, name).ok()?,
                _ => model.add_sheet(name).ok()?,
            }
        }
        // Lejos de los datos, para no referirse a sí misma.
        let (row, column) = (1_000_000, 16_000);
        model.update_cell_with_formula(0, row, column, format!("={text}")).ok()?;
        model.evaluate();
        if unknown(&model.get_cell_value_by_index(0, row, column).ok()?) {
            return None;
        }
        if language == "en" {
            return Some(text.to_string());
        }
        model.set_language("en").ok()?;
        model.set_locale("en").ok()?;
        let translated = model.get_cell_formula(0, row, column).ok()??;
        Some(translated.trim_start_matches('=').to_string())
    };
    attempt(&formula, "en")
        .or_else(|| attempt(&formula, "es"))
        .or_else(|| attempt(&swap_separators(&formula, ';', ','), "en"))
        .or_else(|| attempt(&swap_separators(&formula, ',', ';'), "es"))
        .unwrap_or(formula)
}

/// Funciones que Excel guarda con un prefijo por ser posteriores a 2007.
const NEWER: &[&str] = &[
    "CONCAT", "TEXTJOIN", "IFS", "SWITCH", "MAXIFS", "MINIFS", "XLOOKUP", "XMATCH", "LET", "FILTER", "SORT", "SORTBY",
    "UNIQUE", "SEQUENCE", "DAYS", "IFNA", "XOR", "ISOWEEKNUM",
];

pub fn for_file(formula: &str) -> String {
    let mut out = String::with_capacity(formula.len());
    let mut word = String::new();
    let mut quoted = false;
    for character in formula.chars() {
        if !quoted && (character.is_alphanumeric() || matches!(character, '_' | '.')) {
            word.push(character);
            continue;
        }
        if character == '(' && NEWER.contains(&word.to_uppercase().as_str()) {
            out.push_str(if matches!(word.to_uppercase().as_str(), "FILTER" | "SORT") { "_xlfn._xlws." } else { "_xlfn." });
        }
        out.push_str(&word);
        word.clear();
        out.push(character);
        if character == '"' {
            quoted = !quoted;
        }
    }
    out + &word
}

/// Rellena el valor de cada fórmula. Las que el motor no conoce conservan el
/// que tenían. Devuelve las que dan error, como `Gastos!C4: #DIV/0!`.
pub fn evaluate(sheets: &mut [Sheet]) -> Result<Vec<String>> {
    let cells: usize = sheets.iter().map(|sheet| sheet.cells.len()).sum();
    if cells > MAX_CELLS || sheets.iter().all(|sheet| sheet.cells.values().all(|cell| cell.formula.is_none())) {
        return Ok(Vec::new());
    }
    let mut model = Model::new_empty("nova", "en", "UTC", "en").map_err(failed)?;
    for (index, sheet) in sheets.iter().enumerate() {
        match index {
            0 => model.rename_sheet_by_index(0, &sheet.name),
            _ => model.add_sheet(&sheet.name),
        }
        .map_err(failed)?;
    }
    for (index, sheet) in sheets.iter().enumerate() {
        for ((row, column), cell) in &sheet.cells {
            let (index, row, column) = (index as u32, *row as i32 + 1, *column as i32 + 1);
            match (&cell.formula, &cell.value) {
                (Some(formula), _) => {
                    let formula = formula.replace("_xlfn.", "").replace("_xlws.", "");
                    model.update_cell_with_formula(index, row, column, format!("={formula}"))
                }
                (None, Value::Number(number) | Value::Date(number)) => {
                    model.update_cell_with_number(index, row, column, *number)
                }
                (None, Value::Bool(flag)) => model.update_cell_with_bool(index, row, column, *flag),
                (None, Value::Text(text) | Value::Error(text)) => model.update_cell_with_text(index, row, column, text),
                (None, Value::Empty) => Ok(()),
            }
            .map_err(failed)?;
        }
    }
    model.evaluate();
    let mut problems = Vec::new();
    for (index, sheet) in sheets.iter_mut().enumerate() {
        for ((row, column), cell) in sheet.cells.iter_mut().filter(|(_, cell)| cell.formula.is_some()) {
            let place = format!("{}!{}", sheet.name, super::sheet::name_of(*row, *column));
            let value = model
                .get_cell_value_by_index(index as u32, *row as i32 + 1, *column as i32 + 1)
                .map_err(failed)?;
            if unknown(&value) {
                problems.push(format!("{place}: no se entiende la fórmula ={}", cell.formula.clone().unwrap_or_default()));
                continue;
            }
            cell.value = match value {
                CellValue::None => Value::Empty,
                CellValue::Number(number) if matches!(cell.value, Value::Date(_)) || super::sheet::is_date(&cell.format) => {
                    Value::Date(number)
                }
                CellValue::Number(number) => Value::Number(number),
                CellValue::Boolean(flag) => Value::Bool(flag),
                CellValue::String(text) if is_error(&text) => {
                    problems.push(format!("{place}: {text}"));
                    Value::Error(text)
                }
                CellValue::String(text) => Value::Text(text),
            };
        }
    }
    Ok(problems)
}

fn is_error(text: &str) -> bool {
    matches!(
        text,
        "#DIV/0!" | "#N/A" | "#NAME?" | "#NULL!" | "#NUM!" | "#REF!" | "#VALUE!" | "#SPILL!" | "#CIRC!" | "#CALC!"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formulas_end_up_in_the_language_of_the_file() {
        let sheets = ["Uno".to_string(), "Hoja 2".into()];
        for (written, stored) in [
            ("=SUM(B1:B2)", "SUM(B1:B2)"),
            ("=SUMA(B1:B2)", "SUM(B1:B2)"),
            ("=SUMA(B1,B2)", "SUM(B1,B2)"),
            ("=SUM(B1;B2)", "SUM(B1,B2)"),
            ("=SI(B1>1;\"a;b\";\"no\")", "IF(B1>1,\"a;b\",\"no\")"),
            ("=REDONDEAR(B1*1,21;2)", "ROUND(B1*1.21,2)"),
            ("='Hoja 2'!A1*2", "'Hoja 2'!A1*2"),
            ("=INVENTADA(1)", "INVENTADA(1)"),
        ] {
            assert_eq!(canonical(written, &sheets), stored);
        }
    }

    #[test]
    fn newer_functions_carry_their_prefix() {
        assert_eq!(for_file("XLOOKUP(A1,B:B,C:C)&\"CONCAT(\""), "_xlfn.XLOOKUP(A1,B:B,C:C)&\"CONCAT(\"");
        assert_eq!(for_file("SUM(IFS(A1>1,2))"), "SUM(_xlfn.IFS(A1>1,2))");
    }
}
