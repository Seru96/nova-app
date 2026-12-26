//! Si el usuario pide un Word, un Excel o un PDF, recibe ese archivo.
//!
//! No depende de que el modelo acierte: los pequeños escriben el documento en
//! Markdown y dicen que no saben crear archivos. Aquí se reconoce lo que se ha
//! pedido y, si al terminar la respuesta falta, se crea con lo que haya escrito.

use crate::brain::Brain;
use crate::chat::file_block;
use crate::model_engine::{EngineMessage, GenerateRequest, OutputFormat};
use crate::office::markdown::{self, plain, Block};
use crate::office::{sheet, Format};
use crate::protocol::*;
use crate::stream_parser::{Piece, StreamParser};
use anyhow::{bail, Context, Result};
use chrono::Utc;
use regex::Regex;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use tokio_util::sync::CancellationToken;

fn pattern(text: &str) -> Regex {
    Regex::new(text).expect("patrón fijo y probado")
}

// ------------------------------------------------------------ Lo que se pide ---

#[derive(Debug, Clone, Default)]
pub struct Request {
    pub formats: Vec<Format>,
    text: String,
    /// Puede bastar con convertir un documento que ya está en la conversación.
    converts: bool,
    /// Pide un formato que Nova no comprueba, como Markdown o CSV.
    pub other: bool,
    /// Se queja de lo que ha recibido, y formatos que no quiere.
    complains: bool,
    refused: Vec<Format>,
    /// No dice nada más que la queja: ni cambios ni otro tema.
    only_format: bool,
    /// El documento del que se queja: su id y su título.
    subject: Option<(String, String)>,
}

static MENTION: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"\b(docx|word|xlsx|excel|pdfs?|hojas? de calculo|spreadsheet|markdown|md|csv|txt|html|json|pptx|powerpoint)\b"));
/// Lo que va delante de un formato que falta: «eso no es un…», «no me has dado un…».
static LACKS: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"((^|[^\w\s]\s*|\b(eso|esto|este|ese|pero|sigue|aun|todavia|has \w+) )no (es|son|era)|\bsigue sin ser|\bno (me|nos) has \w+) (un |una |el )?(archivo |documento |fichero )?(de |en )?(microsoft )?$",
    )
});
/// Lo que va delante de un formato que no quiere: «no me vale en…», «eso es un…».
static REFUSES: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(\bno ((me|nos|te|lo|la|los|las) )*(vale|valen|sirve|sirven|quiero|queria|necesito|pedi|he pedido|hagas|crees)( que sea)?|(^|[^\w\s]\s*|\b(eso|esto|este|ese|pero|sino|y) )(es|son|sigue siendo|esta)|\b(me|nos) has (dado|hecho|enviado|mandado|creado|generado|pasado)) (en |un |una |el |como )*(archivo |documento |fichero )?(de |en )?$",
    )
});
static NOT_ASKED: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"\bno (es|era) (eso )?lo que (te )?(habia |he )?pedi(do)?\b|\bno (es|era|me vale|me sirve)\b[^.]*\b(formato|archivo|fichero)\b")
});
/// Las palabras de una queja de formato. Con cualquier otra, puede pedir cambios.
static ONLY_FORMAT: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"^(\W*\b(no|si|eso|esto|ese|este|es|son|era|sigue|siendo|sin|ser|un|una|el|la|lo|los|en|de|del|a|al|y|e|ni|o|pero|sino|que|me|te|se|nos|has|he|habia|dado|hecho|enviado|mandado|creado|generado|pasado|pedi|pedido|dije|dicho|vale|valen|sirve|sirven|quiero|queria|quisiera|necesito|haz|hazlo|hazmelo|damelo|dame|pasalo|pasamelo|ponlo|ponmelo|conviertelo|puedes|por|favor|porfa|gracias|oye|vaya|nova|otra|vez|ya|todavia|aun|como|cual|tal|mismo|real|verdad|formato|archivo|documento|fichero|texto|plano|microsoft|docx|word|xlsx|excel|pdf|hoja|calculo|markdown|md|txt)\b)+\W*$",
    )
});
/// Habla de un archivo suyo, no de lo que ha hecho Nova.
static THEIRS: LazyLock<Regex> = LazyLock::new(|| pattern(r"\b(adjunt\w+|he subido|te paso|mi (archivo|documento|fichero))\b"));
/// Pedir algo hecho. «Lee», «resume» o «explica» no lo son.
const ASK_VERBS: &str = r"\b(haz(me|nos|lo|la|melo|mela)?|hacer(me|lo|la)?|haga[sn]?|crea\w*|cree[sn]?|gener[aeo]\w*|escrib\w+|redact\w+|prepar\w+|elabor\w+|monta\w*|dame\w*|pasa\w*|convert\w+|convier\w+|export\w+|guard[ae]\w*|quiero|quisiera|querria|necesit\w+|mandame\w*|enviame\w*|sacame\w*|pon(me|lo|la|melo)?|transform\w+|make|create|write|generate|convert|save|give|need|want|draft)\b";
static ASKS: LazyLock<Regex> = LazyLock::new(|| pattern(ASK_VERBS));
/// Un encargo sin verbo: «un docx de ejemplo», «y en PDF».
static BARE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"^((y|ahora|mejor|tambien|pero|vale|ok)[ ,]+)*(un|una|en|a|como|lo mismo|el mismo)\b"));
static CONVERTS: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"\b(pasa\w*|convert\w+|convier\w+|export\w+|guard[ae]\w*|transform\w+|mismo|save|convert)\b|\b(ponlo|damelo|hazlo|quiero|lo|y|ahora|tambien) (en|a)\b")
});
/// Piden una explicación o un programa que haga archivos, no el archivo. «Para la
/// web» solo dice dónde se va a usar.
static ABOUT: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"\bcomo (se |puedo |podria |debo )?(hace|hago|crea|crear|hacer|genera|generar|convierte|convertir|convierto|pasar|paso|exportar|exporto|guardar|guardo)\b|\bhow (to|do|can)\b|^\W*(sabes|eres capaz)\b|\b(macro|comando)\b|\b(en|con|usando|in|with|using) (python|javascript)\b",
    )
});
/// Pide un programa: el archivo que se nombra detrás lo hará él.
static PROGRAM: LazyLock<Regex> = LazyLock::new(|| {
    let noun = r"(script|programa|codigo|funcion|aplicacion|app|pagina web|web)";
    let filler = r"((un|una|el|la|me|nuev[oa]|pequen[oa]|sencill[oa]|simple|a|the|small|new) )*";
    pattern(&format!(r"(^\W*|{ASK_VERBS} ){filler}{noun}\b"))
});
/// Quiere todo en un mismo archivo.
static JOINS: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"\b(junt[ae]\w*|juntar\w*|un[ei]\w{0,3}l[oa]s?|un(e|ir) (todo|las|los|ambos|ambas)|combin\w+|reun[ei]\w*|un (solo|mismo|unico)|merge|combine|join)\b")
});
/// La respuesta dice que entrega un archivo.
static CLAIMS: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"\b(aqui (tienes|esta|va)|he (creado|generado|preparado|guardado)|te (dejo|adjunto|paso)|here is|i have created) (ya )?(el|la|tu|un|una|the|your|a) (\w+ )?(en |de |en formato )?(microsoft )?(docx|word|pdf|xlsx|excel)\b",
    )
});

/// Sin tildes ni mayúsculas, que en un mensaje rápido se olvidan.
pub(crate) fn simple(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .map(|character| match character {
            'á' => 'a',
            'é' => 'e',
            'í' => 'i',
            'ó' => 'o',
            'ú' | 'ü' => 'u',
            other => other,
        })
        .collect()
}

/// Lo nombra como resultado y no como algo que ya existe: «en PDF» frente a
/// «de este PDF».
fn is_target(before: &str, named: bool) -> bool {
    let words: Vec<&str> =
        before.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty() && *word != "microsoft").collect();
    let word = |back: usize| words.len().checked_sub(back).and_then(|at| words.get(at)).copied().unwrap_or_default();
    let (last, second, third) = (word(1), word(2), word(3));
    if named {
        // Con nombre, casi siempre es un archivo que ya está ahí.
        return ["como", "a", "llamado", "llamada", "llamalo", "nombre", "archivo", "documento", "as", "un"].contains(&last)
            && !["del", "el", "este", "ese"].contains(&second)
            || ASKS.is_match(last);
    }
    match last {
        "este" | "ese" | "esta" | "esa" | "aquel" | "del" | "al" | "mi" | "tu" | "su" | "mis" | "tus" | "sus" | "this" | "that"
        | "my" | "abre" | "abrir" | "abreme" | "lee" | "leer" | "mira" | "analiza" | "resume" | "revisa" | "adjunto" | "sin"
        | "no" | "open" | "read" => false,
        "el" | "la" | "los" | "las" | "the" => ASKS.is_match(second),
        "un" | "una" | "unos" | "a" => {
            !["adjunto", "abre", "lee", "analiza", "resume", "revisa", "sobre", "desde"].contains(&second)
                && (second != "de" || ["ejemplo", "plantilla", "modelo"].contains(&third))
        }
        "de" | "en" => !["resumen", "traduccion", "analisis", "contenido", "texto"].contains(&second) || last == "en",
        _ => true,
    }
}

impl Request {
    /// Reconoce qué archivos espera recibir quien escribe `text`.
    pub fn read(text: &str) -> Self {
        let mut request = Self { text: text.trim().into(), ..Self::default() };
        let plain = simple(&request.text);
        let bare = BARE.is_match(&plain) && plain.split_whitespace().count() <= 12;
        if ABOUT.is_match(&plain) {
            return request;
        }
        let asks = ASKS.is_match(&plain) || bare;
        let theirs = THEIRS.is_match(&plain);
        request.complains = !theirs && NOT_ASKED.is_match(&plain);
        request.only_format = ONLY_FORMAT.is_match(&plain);
        for found in MENTION.find_iter(&plain) {
            let format = match found.as_str() {
                "docx" | "word" => Some(Format::Word),
                "pdf" | "pdfs" => Some(Format::Pdf),
                "markdown" | "md" | "csv" | "txt" | "html" | "json" | "pptx" | "powerpoint" => None,
                _ => Some(Format::Sheet),
            };
            let mut before = plain[..found.start()].trim_end_matches('.');
            if PROGRAM.is_match(before) {
                continue;
            }
            let named = before.len() < found.start() && before.ends_with(|c: char| c.is_alphanumeric());
            if named {
                before = before.trim_end_matches(|c: char| !c.is_whitespace());
            }
            let lacks = !theirs && LACKS.is_match(before);
            if !lacks && REFUSES.is_match(before) {
                request.complains |= !theirs;
                request.refused.extend(format);
                continue;
            }
            request.complains |= lacks;
            if lacks || asks && is_target(before, named) {
                match format {
                    Some(format) if !request.formats.contains(&format) => request.formats.push(format),
                    Some(_) => {}
                    None => request.other = true,
                }
            }
        }
        request.converts = !request.formats.is_empty() && (request.complains || CONVERTS.is_match(&plain));
        request
    }

    /// Como `read`, pero una queja como «eso es un Markdown» se refiere al
    /// formato que se pidió antes en la conversación.
    pub fn read_in(brain: &Brain, conversation_id: &str, text: &str) -> Result<Self> {
        let mut request = Self::read(text);
        if !request.complains {
            return Ok(request);
        }
        if request.is_empty() && !request.other {
            request.inherit(brain, conversation_id)?;
        }
        if !request.is_empty() {
            let artifacts = brain.store.artifacts(conversation_id)?;
            let last = artifacts.into_iter().rev().find(|one| written(one).is_some() || one.kind == ArtifactKind::Sheet);
            request.subject = last.filter(|one| request.can_come_from(one)).map(|one| (one.id, one.title));
        }
        Ok(request)
    }

    /// Todo lo pedido sale de `artifact` sin escribir nada más.
    fn can_come_from(&self, artifact: &Artifact) -> bool {
        let content = written(artifact);
        self.formats
            .iter()
            .all(|format| artifact.kind == kind_of(*format) || content.as_deref().is_some_and(|text| usable(text, *format)))
    }

    /// Se queja de un documento que Nova puede entregar bien sin el modelo.
    pub fn fixes_earlier(&self) -> bool {
        self.subject.is_some()
    }

    /// Basta con entregar el documento anterior. El modelo no interviene: al
    /// escribirlo otra vez, los pequeños lo acortan.
    pub fn needs_no_model(&self) -> bool {
        self.only_format && self.fixes_earlier()
    }

    fn inherit(&mut self, brain: &Brain, conversation_id: &str) -> Result<()> {
        let messages = brain.store.messages(conversation_id)?;
        // El último es el mensaje que se está leyendo.
        let asked = messages.iter().rev().filter(|message| message.role == Role::User).skip(1).take(4);
        if let Some(asked) = asked.map(|message| Self::read(&message.content)).find(|asked| !asked.is_empty() || asked.other) {
            self.other = asked.other;
            self.formats = asked.formats;
            self.formats.retain(|format| !self.refused.contains(format));
            self.converts = !self.formats.is_empty();
        }
        Ok(())
    }

    /// Quiere un solo archivo con todo.
    pub fn joins(&self) -> bool {
        JOINS.is_match(&simple(&self.text))
    }

    pub fn is_empty(&self) -> bool {
        self.formats.is_empty()
    }

    fn names(&self) -> String {
        self.formats.iter().map(|format| label(*format)).collect::<Vec<_>>().join(" y ")
    }

    fn topic_note(&self) -> &'static str {
        if self.complains {
            "Es el mismo encargo de antes en la conversación: no cambies de tema."
        } else {
            "Si no ha dicho de qué trata, elige tú un ejemplo útil en vez de preguntar."
        }
    }

    /// Lo que debe saber el modelo cuando solo puede escribir.
    pub fn chat_note(&self, brain: &Brain, conversation_id: &str) -> Result<String> {
        if self.is_empty() {
            return Ok(String::new());
        }
        let mut note = format!(
            "\n\nEl usuario espera recibir un archivo: {}. En este modo sí puedes dárselo, porque Nova lo crea con lo que \
             escribas. Escribe el documento completo y terminado, en Markdown, dentro de <artifact kind=\"document\" \
             title=\"Título del documento\">…</artifact>, y fuera solo una frase corta. No digas que no puedes crear \
             archivos, no hables de Markdown ni de copiar y pegar, y no le pidas cambiar de modo. {}",
            self.names(),
            match &self.subject {
                Some((_, title)) => format!("Se refiere a «{title}», que ya está en la conversación: no cambies de tema."),
                None => self.topic_note().into(),
            }
        );
        if self.formats.contains(&Format::Sheet) {
            note.push(' ');
            note.push_str(SHEET_RULES);
        }
        if let Some(earlier) = self.earlier(brain, conversation_id)? {
            note.push_str(&format!(
                " Si solo quiere «{}» en otro formato, sin cambios, no lo escribas otra vez: responde solo con la frase.",
                earlier.title
            ));
        }
        Ok(note)
    }

    /// Lo mismo para el agente, que tiene sus herramientas.
    pub fn agent_note(&self) -> String {
        if self.is_empty() {
            return String::new();
        }
        let tools: Vec<&str> = self
            .formats
            .iter()
            .map(|format| match format {
                Format::Word => "create_document con un «path» acabado en .docx",
                Format::Pdf => "create_document con un «path» acabado en .pdf",
                Format::Sheet => "create_spreadsheet",
            })
            .collect();
        if let Some((_, title)) = &self.subject {
            return format!(
                "\n\nEl usuario espera recibir un archivo: {}. Se queja del formato de «{title}», que ya está en la \
                 conversación: trabaja con ese mismo documento, sin cambiar de tema ni inventar otro. Si no pide más \
                 cambios, no lo escribas otra vez: usa finish con una frase corta y Nova le entrega el archivo con el \
                 contenido entero. Si pide cambios, créalo con {}.",
                self.names(),
                tools.join(" y ")
            );
        }
        format!(
            "\n\nEl usuario espera recibir un archivo: {}. Créalo con {}. {}",
            self.names(),
            tools.join(" y "),
            self.topic_note()
        )
    }

    /// El último documento de la conversación, si puede bastar con convertirlo.
    fn earlier(&self, brain: &Brain, conversation_id: &str) -> Result<Option<Artifact>> {
        if !self.converts {
            return Ok(None);
        }
        Ok(brain.store.artifacts(conversation_id)?.into_iter().rev().find(|artifact| written(artifact).is_some()))
    }
}

const SHEET_RULES: &str = "Para el Excel escribe una tabla de Markdown por cada hoja, con el nombre de la hoja como título \
encima. Los números van sin puntos de millares y los totales pueden ser fórmulas como =SUM(B2:B5); la cabecera es la fila 1.";

fn label(format: Format) -> &'static str {
    match format {
        Format::Word => "Word (.docx)",
        Format::Pdf => "PDF (.pdf)",
        Format::Sheet => "Excel (.xlsx)",
    }
}

fn kind_of(format: Format) -> ArtifactKind {
    match format {
        Format::Word => ArtifactKind::Word,
        Format::Pdf => ArtifactKind::Pdf,
        Format::Sheet => ArtifactKind::Sheet,
    }
}

pub fn format_of(kind: ArtifactKind) -> Option<Format> {
    [Format::Word, Format::Pdf, Format::Sheet].into_iter().find(|format| kind_of(*format) == kind)
}

// ----------------------------------------------------- Lo que ha escrito Nova ---

/// Texto en Markdown de un artefacto que se puede pasar a otro formato.
fn written(artifact: &Artifact) -> Option<String> {
    if artifact.kind == ArtifactKind::Code && is_csv(artifact.language.as_deref().unwrap_or_default()) {
        return table_of(&artifact.content);
    }
    let markdown = || {
        matches!(artifact.language.as_deref().unwrap_or_default().to_lowercase().as_str(), "" | "markdown" | "md" | "text" | "txt")
    };
    let fits = match artifact.kind {
        ArtifactKind::Document | ArtifactKind::Email | ArtifactKind::Word | ArtifactKind::Pdf => true,
        ArtifactKind::Code => markdown(),
        _ => false,
    };
    (fits && !artifact.content.trim().is_empty()).then(|| artifact.content.clone())
}

/// Es un texto que se puede juntar con otros en un documento.
pub fn is_text(artifact: &Artifact) -> bool {
    written(artifact).is_some()
}

/// Es una página web, entera o en código.
pub fn is_page(artifact: &Artifact) -> bool {
    let language = artifact.language.as_deref().unwrap_or_default().to_lowercase();
    artifact.kind == ArtifactKind::Html
        || artifact.kind == ArtifactKind::Code && ["html", "css"].contains(&language.as_str())
}

/// Además del documento, quiere una página: «un informe en Word y una web». No lo
/// es «un texto para la web», ni si pide juntarlo todo en un archivo.
pub fn wants_page(text: &str) -> bool {
    static PAGE: LazyLock<Regex> = LazyLock::new(|| {
        pattern(r"(?:\b(\w+) )?\b(?:un|una|el|la|mi|a|the|en) (?:\w+ )?(?:pagina|web|website|sitio|landing|html|app|aplicacion|juego|game)\b")
    });
    let plain = simple(text);
    !JOINS.is_match(&plain)
        && PAGE
            .captures_iter(&plain)
            .any(|found| !found.get(1).is_some_and(|word| ["para", "de", "en", "sobre", "for", "of", "on"].contains(&word.as_str())))
}

fn is_csv(language: &str) -> bool {
    ["csv", "tsv"].contains(&language.to_lowercase().as_str())
}

/// Una tabla en CSV como tabla de Markdown.
fn table_of(csv: &str) -> Option<String> {
    let csv = csv.trim();
    let first = csv.lines().next()?;
    let separator = [';', '\t', ','].into_iter().max_by_key(|mark| first.matches(*mark).count())?;
    let (mut rows, mut row, mut cell) = (Vec::new(), Vec::new(), String::new());
    let mut quoted = false;
    let mut letters = csv.chars().peekable();
    while let Some(letter) = letters.next() {
        match letter {
            '"' if quoted && letters.peek() == Some(&'"') => {
                letters.next();
                cell.push('"');
            }
            '"' if quoted || cell.trim().is_empty() => quoted = !quoted,
            '\n' if !quoted => {
                row.push(std::mem::take(&mut cell));
                rows.push(std::mem::take(&mut row));
            }
            _ if letter == separator && !quoted => row.push(std::mem::take(&mut cell)),
            '\n' | '\r' => cell.push(' '),
            '|' => cell.push_str("\\|"),
            _ => cell.push(letter),
        }
    }
    row.push(cell);
    rows.push(row);
    let columns = rows[0].len();
    if columns < 2 {
        return None;
    }
    let mut table = String::new();
    for (index, mut row) in rows.into_iter().filter(|row| row.iter().any(|cell| !cell.trim().is_empty())).enumerate() {
        row.resize(columns.max(row.len()), String::new());
        table.push_str(&format!("| {} |\n", row.iter().map(|cell| cell.trim()).collect::<Vec<_>>().join(" | ")));
        if index == 0 {
            table.push_str(&format!("|{}\n", "---|".repeat(columns)));
        }
    }
    Some(table)
}

/// «presupuesto (2).docx» y «Presupuesto» son el mismo documento.
pub fn same_title(file: &str, title: &str) -> bool {
    static NUMBER: LazyLock<Regex> = LazyLock::new(|| pattern(r" \(\d+\)$"));
    let stem = |name: &str| {
        let name = name.trim();
        let name = match name.rsplit_once('.') {
            Some((stem, extension)) if Format::parse(extension).is_some() => stem,
            _ => name,
        };
        simple(&NUMBER.replace(name, ""))
    };
    stem(file) == stem(&file_stem(title))
}

fn has_table(blocks: &[Block]) -> bool {
    blocks.iter().any(|block| matches!(block, Block::Table { .. }))
}

fn usable(content: &str, format: Format) -> bool {
    !content.trim().is_empty() && (format != Format::Sheet || has_table(&markdown::parse(content)))
}

/// El documento, si el modelo lo ha escrito en el propio mensaje: su sitio y
/// su texto.
fn inside(message: &str) -> Option<(std::ops::Range<usize>, String)> {
    static FENCE: LazyLock<Regex> =
        LazyLock::new(|| pattern(r"(?ms)^```[ \t]*(\w*)[^\n]*\n(.*?)^```[ \t]*$"));
    let shaped = |text: &str| {
        let blocks = markdown::parse(text);
        has_table(&blocks) || blocks.iter().any(|block| matches!(block, Block::Heading { .. })) && blocks.len() > 1
    };
    let fences: Vec<_> = FENCE.captures_iter(message).collect();
    let best = fences
        .iter()
        .filter(|found| {
            let language = found[1].to_lowercase();
            ["markdown", "md"].contains(&language.as_str())
                || is_csv(&language) && table_of(&found[2]).is_some()
                || ["", "text", "txt"].contains(&language.as_str()) && shaped(&found[2])
        })
        .max_by_key(|found| found[2].len());
    if let Some(found) = best {
        let content = if is_csv(&found[1]) { table_of(&found[2])? } else { found[2].to_string() };
        return Some((found.get(0)?.range(), content));
    }
    // Un programa no es el documento.
    if !fences.is_empty() || !shaped(message) {
        return None;
    }
    // Desde el primer título o la primera tabla: antes solo hay un saludo.
    let mut at = 0;
    for line in message.split_inclusive('\n') {
        if line.starts_with(['#', '|']) {
            let end = message.find("[[artifact:").unwrap_or(message.len());
            return (at < end).then(|| (at..end, message[at..end].to_string()));
        }
        at += line.len();
    }
    None
}

static EXCUSE: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(?i)\b(no (me )?(puedo|es posible|soy capaz|tengo (la )?(capacidad|posibilidad|forma))|can't|cannot|unable to)\b.{0,80}\b(crea|gener|envia|entreg|adjunt|descarg|export|guard|archivo|fichero|docx|word|xlsx|excel|pdf|creat|generat|file)|\bcopia\w*\b.{0,60}\bpega|modo \W{0,2}agente|\bmarkdown\b",
    )
});

/// Quita los párrafos que niegan lo que sí se ha hecho o explican cómo hacerlo
/// a mano, y las repeticiones.
fn without_excuses(message: &str) -> String {
    let mut kept: Vec<&str> = Vec::new();
    for part in message.split("\n\n").map(str::trim).filter(|part| !part.is_empty()) {
        // Algunos modelos repiten la misma frase antes y después del documento.
        if part.contains("[[artifact:") || !EXCUSE.is_match(part) && !kept.contains(&part) {
            kept.push(part);
        }
    }
    let text = kept.join("\n\n");
    let marks = MARK.replace_all(&text, "");
    if marks.trim().is_empty() { format!("Aquí lo tienes.\n\n{text}") } else { text }
}

static MARK: LazyLock<Regex> = LazyLock::new(|| pattern(r"\[\[artifact:([\w-]+)\]\]"));

// ---------------------------------------------------------------- La entrega ---

/// Completa la respuesta con los archivos pedidos que falten. `renewed` son los
/// que el modelo ha escrito de nuevo, con el formato que tenían.
pub async fn complete(
    brain: &Arc<Brain>,
    message: &mut ChatMessage,
    request: &Request,
    renewed: &[(String, Format)],
    cancel: &CancellationToken,
) -> Result<()> {
    let conversation = message.conversation_id.clone();
    let mut done = false;
    for (id, format) in renewed {
        if let Some(artifact) = brain.store.artifact(id)?.filter(|artifact| !artifact.on_disk()) {
            // Una hoja sin tablas se queda como documento.
            if usable(&artifact.content, *format) {
                deliver(brain, &conversation, id.clone(), &artifact.title, artifact.content, *format).await?;
                done = true;
            }
        }
    }
    let mut shown = Vec::new();
    for id in MARK.captures_iter(&message.content).map(|found| found[1].to_string()) {
        shown.extend(brain.store.artifact(&id)?);
    }
    let mut missing: Vec<Format> =
        request.formats.iter().copied().filter(|format| !shown.iter().any(|one| one.kind == kind_of(*format))).collect();
    if missing.is_empty() {
        if done || !request.is_empty() {
            message.content = without_excuses(&message.content);
        }
        return Ok(());
    }

    // Si ya era un archivo bueno, otro igual no arregla nada: se enseña y se explica.
    if let Some((id, _)) = &request.subject {
        if let Some(artifact) = brain.store.artifact(id)? {
            let format = format_of(artifact.kind).filter(|format| missing.contains(format));
            let path = brain.store.file_path(id)?.or(artifact.path);
            if let (Some(format), Some(path)) = (format, path) {
                if matches!(crate::documents::read(Path::new(&path)).await, Some(Ok(_))) {
                    message.content.push_str(&format!(
                        "\n\n[[artifact:{id}]]\n\nLo he comprobado: este archivo ya es un {} de verdad y se abre bien. En el \
                         chat ves una vista previa; ábrelo o descárgalo desde su tarjeta.",
                        label(format)
                    ));
                    missing.retain(|one| *one != format);
                }
            }
        }
        if missing.is_empty() {
            message.content = without_excuses(&message.content);
            return Ok(());
        }
    }

    let mut sources: Vec<(Option<String>, String, String)> = shown
        .iter()
        .filter_map(|artifact| {
            // El borrador se convierte en el archivo; un archivo hecho se queda.
            let id = (!artifact.on_disk()).then(|| artifact.id.clone());
            Some((id, artifact.title.clone(), written(artifact)?))
        })
        .collect();
    let fits = |sources: &[(Option<String>, String, String)]| {
        missing.iter().all(|format| sources.iter().any(|(_, _, content)| usable(content, *format)))
    };
    if !fits(&sources) {
        if let Some((place, content)) = inside(&message.content).filter(|(_, content)| missing.iter().any(|f| usable(content, *f))) {
            let id = new_id();
            message.content.replace_range(place, &format!("\n\n[[artifact:{id}]]\n\n"));
            sources.push((Some(id), title_of(&content, &request.text), content));
        }
    }
    if sources.is_empty() {
        if let Some(earlier) = request.earlier(brain, &conversation)? {
            let content = earlier.content.clone();
            if missing.iter().all(|format| usable(&content, *format)) {
                sources.push((None, earlier.title, content));
            }
        }
    }
    if !fits(&sources) {
        // Una pregunta corta espera respuesta, no un documento inventado.
        let said = message.content.trim();
        if said.ends_with('?') && !EXCUSE.is_match(said) {
            return Ok(());
        }
        let content = write(brain, message, request, cancel).await?;
        sources.push((None, title_of(&content, &request.text), content));
    }

    for format in missing {
        let mut found = false;
        for (id, title, content) in &mut sources {
            if !usable(content, format) {
                continue;
            }
            found = true;
            let taken = id.take();
            let fresh = taken.is_none();
            let id = taken.unwrap_or_else(new_id);
            deliver(brain, &conversation, id.clone(), title, content.clone(), format).await?;
            if fresh {
                message.content.push_str(&format!("\n\n[[artifact:{id}]]"));
            }
        }
        if !found {
            bail!("El modelo no ha escrito nada que se pueda guardar como {}. Pídeselo otra vez.", label(format));
        }
    }
    message.content = without_excuses(&message.content);
    Ok(())
}

/// Si la respuesta dice que entrega un Word y no lo hay, lo pide como si lo
/// hubiera pedido el usuario. Sin nada que convertir, lo desmiente.
pub fn keep_word(brain: &Brain, message: &mut ChatMessage, request: &mut Request) -> Result<()> {
    if !request.is_empty() {
        return Ok(());
    }
    let said = simple(&message.content);
    let Some(claim) = CLAIMS.find(&said) else { return Ok(()) };
    let format = match claim.as_str().rsplit(' ').next() {
        Some("docx" | "word") => Format::Word,
        Some("pdf") => Format::Pdf,
        _ => Format::Sheet,
    };
    let known = brain.store.shown_artifacts(&message.conversation_id)?;
    if known.iter().any(|artifact| artifact.kind == kind_of(format)) {
        return Ok(());
    }
    let draft = known
        .iter()
        .filter(|artifact| !artifact.on_disk() && message.content.contains(&format!("[[artifact:{}]]", artifact.id)))
        .find_map(written)
        .or_else(|| inside(&message.content).map(|(_, content)| content));
    if draft.is_some_and(|content| usable(&content, format)) && !request.refused.contains(&format) {
        request.formats.push(format);
    } else {
        message.content.push_str(&format!("\n\nEn realidad no he creado ningún archivo {}. Pídemelo y lo hago.", label(format)));
    }
    Ok(())
}

/// Segunda oportunidad: se pide solo el contenido, sin nada más.
async fn write(brain: &Brain, message: &ChatMessage, request: &Request, cancel: &CancellationToken) -> Result<String> {
    let engine = brain.engine_for(&message.conversation_id)?;
    let window = engine.context_window();
    let max_tokens = 8_000.min((window / 3) as u32);
    let mut messages = crate::chat::history(brain, &message.conversation_id, window / 3, false, true)?;
    // El guardado a medias de esta misma respuesta no aporta nada.
    while messages.last().is_some_and(|last| last.role != Role::User) {
        messages.pop();
    }
    let last = messages.pop().map(|last| last.text).unwrap_or_else(|| request.text.clone());
    let notes = message.content.trim();
    let notes = if notes.is_empty() || EXCUSE.is_match(notes) {
        String::new()
    } else {
        format!("\n\nNotas ya preparadas para el documento:\n{}", file_block("notas", &crate::tools::clip(notes, 8_000)))
    };
    let rules = if request.formats.contains(&Format::Sheet) { SHEET_RULES } else { "" };
    messages.push(EngineMessage::user(format!(
        "{last}{notes}\n\nEscribe ahora ese documento, completo y terminado, en Markdown y empezando por su título con «# ». \
         {rules} Si falta el tema, elige un ejemplo útil. Devuelve solo el documento: sin saludo, sin explicaciones y sin \
         decir en qué formato está."
    )));
    let reply = engine
        .generate(
            GenerateRequest {
                system: "Escribes documentos listos para usar, en el idioma del usuario.".into(),
                messages,
                max_tokens,
                format: OutputFormat::Text,
                meter: Default::default(),
            },
            None,
            cancel.clone(),
        )
        .await?;
    let mut parser = StreamParser::default();
    let mut pieces = parser.push(&reply);
    pieces.extend(parser.finish());
    let (mut text, mut artifact) = (String::new(), String::new());
    for piece in pieces {
        match piece {
            Piece::Text(more) => text.push_str(&more),
            Piece::ArtifactDelta(more) => artifact.push_str(&more),
            _ => {}
        }
    }
    let text = if artifact.trim().is_empty() { text } else { artifact };
    let text = inside(&text).map_or(text, |(_, content)| content);
    if text.trim().is_empty() {
        bail!("El modelo no ha escrito el documento. Pídeselo otra vez.");
    }
    Ok(text)
}

fn title_of(content: &str, asked: &str) -> String {
    let heading = markdown::parse(content).iter().find_map(|block| match block {
        Block::Heading { spans, .. } => Some(plain(spans)),
        _ => None,
    });
    heading.filter(|title| !title.trim().is_empty()).unwrap_or_else(|| title_from(asked))
}

/// Nombre de archivo válido en Windows, macOS y iOS.
fn file_stem(title: &str) -> String {
    let title = title.trim();
    let title = match title.rsplit_once('.') {
        Some((stem, extension)) if Format::parse(extension).is_some() || extension.eq_ignore_ascii_case("md") => stem,
        _ => title,
    };
    let clean: String =
        title.chars().map(|c| if c.is_control() || r#"\/:*?"<>|"#.contains(c) { ' ' } else { c }).take(80).collect();
    let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    let clean = clean.trim_matches(['.', ' ']);
    // Nombres que Windows reserva para dispositivos.
    const RESERVED: &[&str] = &["con", "prn", "aux", "nul", "com1", "com2", "com3", "lpt1", "lpt2", "lpt3"];
    if clean.is_empty() || RESERVED.contains(&clean.to_lowercase().as_str()) { "Documento".into() } else { clean.into() }
}

/// Crea el archivo en la carpeta de trabajo, sin pisar ninguno, y lo enseña.
async fn deliver(
    brain: &Brain,
    conversation_id: &str,
    id: String,
    title: &str,
    content: String,
    format: Format,
) -> Result<()> {
    let stem = file_stem(title);
    let name = stem.clone();
    let (bytes, preview) = tokio::task::spawn_blocking(move || {
        let made = format.render(&content, &name, false)?;
        let preview = match format {
            Format::Sheet => sheet::grid(&sheet::load(&made.bytes)?).to_string(),
            _ => content,
        };
        anyhow::Ok((made.bytes, preview))
    })
    .await
    .map_err(|_| anyhow::anyhow!("No se ha podido preparar el archivo."))??;

    let folder = brain.settings().workspace(&brain.data_dir);
    std::fs::create_dir_all(&folder).with_context(|| format!("no se pudo crear {}", folder.display()))?;
    let path = save_new(&crate::tools::clean_path(&folder.canonicalize()?), &stem, format.extension(), &bytes)?;
    let artifact = Artifact {
        id,
        conversation_id: conversation_id.into(),
        title: path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
        kind: kind_of(format),
        language: None,
        content: preview,
        preview: None,
        path: None,
        image_sources: Vec::new(),
        from_photo: false,
        external: false,
        created_in: None,
        updated_at: Utc::now(),
    };
    if let (Format::Word, Some((old, before))) = (format, brain.store.file(&artifact.id)?) {
        if old.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("docx")) {
            brain.store.keep_file(&artifact.id, Utc::now(), &before)?;
        }
    }
    brain.store.save_artifact(&artifact)?;
    brain.store.save_file(&artifact.id, &path, &bytes)?;
    brain.emit(ServerEvent::ArtifactStarted { artifact: Artifact { content: String::new(), ..artifact.clone() } });
    brain.emit(ServerEvent::ArtifactCompleted { artifact });
    Ok(())
}

fn save_new(folder: &Path, stem: &str, extension: &str, bytes: &[u8]) -> Result<PathBuf> {
    use std::io::Write;
    for number in 1..1_000 {
        let suffix = if number == 1 { String::new() } else { format!(" ({number})") };
        let path = folder.join(format!("{stem}{suffix}.{extension}"));
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                file.write_all(bytes).with_context(|| format!("no se pudo escribir {}", path.display()))?;
                return Ok(path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error).with_context(|| format!("no se pudo escribir {}", path.display())),
        }
    }
    bail!("Ya hay demasiados archivos llamados «{stem}».")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::testing::{wait_for, TestBrain};

    fn formats(text: &str) -> Vec<Format> {
        Request::read(text).formats
    }

    #[test]
    fn requests_for_a_file_are_recognised() {
        use Format::{Pdf, Sheet, Word};
        for (text, expected) in [
            ("Hazme un .docx de ejemplo", vec![Word]),
            ("hazme un docx", vec![Word]),
            ("Puedes hacerme un word con una carta de renuncia?", vec![Word]),
            ("un word de ejemplo", vec![Word]),
            ("Créame el Excel de gastos", vec![Sheet]),
            ("Quiero una hoja de cálculo con mis notas", vec![Sheet]),
            ("Hazme la propuesta en Word y PDF, y los gastos en Excel", vec![Word, Pdf, Sheet]),
            ("Escribe un informe y guárdalo como informe.docx", vec![Word]),
            ("Ahora pásamelo a PDF", vec![Pdf]),
            ("y en pdf?", vec![Pdf]),
            ("Hazme un resumen de este PDF en Word", vec![Word]),
            ("Genera un archivo de Microsoft Word", vec![Word]),
            ("Necesito un ejemplo de un docx", vec![Word]),
            ("Create a PDF invoice", vec![Pdf]),
            ("Prepara un texto de bienvenida para la web y dámelo en un Word", vec![Word]),
            ("Prepara dos cosas para la app: un lema y un texto. Júntalo en un Word", vec![Word]),
            ("Hazme un Word con el programa de fiestas", vec![Word]),
        ] {
            assert_eq!(formats(text), expected, "{text}");
        }
        for text in [
            "Hazme un resumen de este PDF", "¿Qué dice el Excel?", "Resume un pdf", "Hazme un resumen del informe.docx",
            "Lee informe.docx y hazme un resumen", "Abre Word y escribe hola", "¿Cómo puedo crear un PDF en Word?",
            "Escribe un script que genere un PDF", "Haz una página web con un botón para exportar a PDF", "Créame una app que convierta Word a PDF",
            "Pasa un Excel a PDF con Python", "Un programa que lea un Excel y haga un PDF", "¿Sabes hacer docx?",
            "¿Es mejor Word o Excel?", "Escríbeme un poema", "Hazme un resumen de un PDF",
            "Escribe un correo diciendo que adjunto el PDF", "Dame ideas sin pdf",
        ] {
            assert_eq!(formats(text), [], "{text}");
        }
    }

    #[test]
    fn complaints_say_what_is_missing_and_what_is_not_wanted() {
        use Format::{Pdf, Sheet, Word};
        for (text, expected) in [
            ("eso no es un word, es un markdown...", vec![Word]),
            ("Esto no es un PDF, es un Word", vec![Pdf]),
            ("No me has dado un excel", vec![Sheet]),
            ("No me vale en PDF, hazlo en Word", vec![Word]),
            ("Hazme un Word de 2 páginas, no me vale en markdown", vec![Word]),
            ("Me has dado un pdf y quiero un excel", vec![Sheet]),
            ("Lo que quiero es un word", vec![Word]),
        ] {
            let request = Request::read(text);
            assert_eq!(request.formats, expected, "{text}");
            assert!(!request.other, "{text}");
        }
        for text in ["El archivo que te adjunto no es un PDF", "No quiero un PDF", "Eso es un markdown"] {
            assert_eq!(formats(text), [], "{text}");
        }
        assert!(Request::read("Guárdamelo en markdown").other && Request::read("Hazme un CSV").other);
    }

    #[test]
    fn a_page_is_a_result_only_when_it_was_asked_for() {
        for text in ["Haz un informe en Word y una página web", "Quiero el catálogo en HTML y la carta en Word"] {
            assert!(wants_page(text), "{text}");
        }
        for text in [
            "Reparte esto en dos hilos: la carta y el catálogo para la web. Dámelo en un Word",
            "Haz una web y una carta, y júntalo en un Word",
            "Hazme la carta y el catálogo en un Word",
        ] {
            assert!(!wants_page(text), "{text}");
        }
    }

    #[tokio::test]
    async fn nova_does_not_announce_a_word_that_does_not_exist() {
        let said = "Aquí tienes el documento Word.";
        let test = TestBrain::new(&[&format!("{said}\n<artifact kind=\"document\" title=\"Lema\"># Lema\n\nHola</artifact>")]);
        let (reply, artifacts) = say(&test, None, "Escribe un lema", ChatMode::Chat).await;
        assert_eq!((artifacts.len(), artifacts[0].kind), (1, ArtifactKind::Word), "{reply:?}");

        let test = TestBrain::new(&[said, "Aquí tienes los pasos para crear un PDF en Word."]);
        let (reply, artifacts) = say(&test, None, "Escribe un lema", ChatMode::Chat).await;
        assert!(artifacts.is_empty() && reply.content.contains("no he creado ningún archivo Word"), "{reply:?}");
        let (reply, _) = say(&test, None, "¿Cómo creo un PDF?", ChatMode::Chat).await;
        assert!(!reply.content.contains("En realidad"), "{reply:?}");
    }

    #[tokio::test]
    async fn a_bare_complaint_delivers_the_same_document_without_the_model() {
        let text = "# Mareas\n\nSuben y bajan.";
        for mode in [ChatMode::Chat, ChatMode::Agent] {
            // Un guion de una sola respuesta: otra llamada al modelo fallaría.
            let test = TestBrain::new(&[&format!("<artifact kind=\"document\" title=\"Mareas\">{text}</artifact>")]);
            let (first, _) = say(&test, None, "Hazme un Word sobre las mareas", ChatMode::Chat).await;
            let conversation = Some(first.conversation_id);
            let (reply, artifacts) = say(&test, conversation.clone(), "eso no es un word, es un markdown...", mode).await;
            assert_eq!((artifacts.len(), reply.error.as_deref()), (1, None), "{reply:?}");
            assert!(reply.content.contains("[[artifact:") && reply.content.contains("Lo he comprobado"), "{reply:?}");

            let (reply, artifacts) = say(&test, conversation, "No me vale en Word, hazlo en PDF", mode).await;
            let pdf = artifacts.iter().find(|one| one.kind == ArtifactKind::Pdf).expect("falta el PDF");
            assert_eq!((pdf.content.trim(), reply.error.as_deref()), (text, None));
            assert_eq!(reply.content, format!("Aquí lo tienes.\n\n[[artifact:{}]]", pdf.id));
            assert_eq!(test.engine.requests.lock().unwrap().len(), 1);
        }
        for more in ["Eso no es un word, y hazlo más largo", "No es un word. Cambia el título", "No me vale en PDF, traduce el Word"] {
            assert!(!Request::read(more).only_format, "{more}");
        }
    }

    /// Un documento que no cabe en el historial no se lleva por delante su tema.
    #[tokio::test]
    async fn a_complaint_about_a_long_document_keeps_its_subject() {
        let long = format!("# Inteligencia artificial\n\n{}", "Las redes neuronales aprenden de ejemplos.\n\n".repeat(300));
        let tag = format!("<artifact kind=\"document\" title=\"Informe\">{long}</artifact>");
        let done = r#"{"thought":"","action":"finish","args":{"result":"He creado el archivo."}}"#;

        // Ya era un Word: se enseña el mismo, sin escribir otro.
        let test = TestBrain::new(&[&tag, done]);
        let (first, _) = say(&test, None, "Hazme un Word de 2 páginas sobre inteligencia artificial", ChatMode::Chat).await;
        let (reply, artifacts) =
            say(&test, Some(first.conversation_id), "eso no es un word, es un markdown, revísalo", ChatMode::Agent).await;
        assert_eq!((artifacts.len(), reply.error.as_deref()), (1, None));
        assert!(reply.content.contains(&format!("[[artifact:{}]]\n\nLo he comprobado", artifacts[0].id)), "{reply:?}");
        let opening = test.engine.requests.lock().unwrap()[1].messages[0].text.clone();
        assert!(opening.contains("Hazme un Word de 2 páginas sobre inteligencia artificial"), "{opening}");
        assert!(opening.contains("Las redes neuronales") && opening.contains("caracteres omitidos"));
        assert!(opening.contains("Se queja del formato de «Informe.docx»") && !opening.contains("ejemplo útil"));

        // Era solo texto: se convierte entero.
        let test = TestBrain::new(&[&tag, done]);
        let (first, _) = say(&test, None, "Escribe un informe sobre inteligencia artificial", ChatMode::Chat).await;
        let (reply, artifacts) =
            say(&test, Some(first.conversation_id), "eso no es un word, es un markdown, revísalo", ChatMode::Agent).await;
        let word = artifacts.iter().find(|one| one.kind == ArtifactKind::Word).expect("falta el Word");
        assert_eq!(word.content.trim(), long.trim());
        assert!(reply.content.contains(&word.id) && !reply.content.contains("Lo he comprobado"), "{reply:?}");
    }

    /// La conversación del Mac: el repaso tomó la queja por una petición de Markdown.
    #[tokio::test]
    async fn a_complaint_about_the_format_ends_in_the_right_file() {
        let create = r#"{"thought":"","action":"create_document","args":{"path":"Mareas.docx","content":"Las mareas"}}"#;
        let finish = r#"{"thought":"","action":"finish","args":{"result":"Aquí tienes el Word."}}"#;
        let doubt = r#"{"ok":false,"problem":"El contenido generado es Markdown y el usuario solicitó explícitamente un archivo Markdown"}"#;
        for complaint in ["eso no es un word, es un markdown, revísalo", "eso es un markdown, revísalo", "No es lo que te pedí, revísalo"] {
            let test = TestBrain::new(&["<artifact kind=\"document\" title=\"Mareas\"># Mareas</artifact>", create, finish, doubt]);
            let (reply, _) = say(&test, None, "Hazme un Word de 2 páginas sobre las mareas, no me vale en markdown", ChatMode::Chat).await;
            let (reply, artifacts) = say(&test, Some(reply.conversation_id), complaint, ChatMode::Agent).await;
            assert!(reply.content.ends_with("]]\n\nAquí tienes el Word."), "{complaint}: {reply:?}");
            // Mismo nombre, también en mayúsculas: Windows y macOS no las distinguen, y
            // un «mareas.docx» sería allí este mismo archivo.
            let words: Vec<_> = artifacts.iter().filter(|one| one.kind == ArtifactKind::Word).collect();
            assert_eq!((words.len(), words[0].title.as_str(), words[0].content.as_str()), (1, "Mareas.docx", "Las mareas"));
            let requests = test.engine.requests.lock().unwrap();
            assert_eq!(requests.len(), 4, "{complaint}");
            assert!(requests[1].messages[0].text.contains("espera recibir un archivo: Word"), "{complaint}");
        }
    }

    #[test]
    fn the_document_is_found_inside_a_message() {
        let fenced = "No puedo crear archivos.\n\n```markdown\n# Carta\n\nHola\n```\n\nCópialo y pégalo en Word.";
        assert_eq!(inside(fenced).unwrap().1, "# Carta\n\nHola\n");
        assert_eq!(inside("Claro:\n\n# Carta\n\nHola").unwrap().1, "# Carta\n\nHola");
        assert!(inside("Usa esto:\n\n```python\n# crea\nimport docx\n```").is_none());
        assert!(inside("No puedo hacerlo.").is_none());
        assert_eq!(without_excuses("No puedo crear archivos.\n\n[[artifact:a]]"), "Aquí lo tienes.\n\n[[artifact:a]]");
        let kept = "No puedo incluir las ventas de mayo: faltan en la tabla.\n\n[[artifact:a]]";
        assert_eq!(without_excuses(kept), kept);
        assert!(same_title("Mi plan (2).docx", "Mi plan") && !same_title("Mi plan.docx", "Otro"));
        assert_eq!(file_stem("Gastos: 2026/12.xlsx"), "Gastos 2026 12");
    }

    async fn say(test: &TestBrain, conversation: Option<String>, text: &str, mode: ChatMode) -> (ChatMessage, Vec<Artifact>) {
        let mut events = test.brain.subscribe();
        let id = test.brain.send_chat(conversation, text, mode, Default::default()).unwrap();
        wait_for(&mut events, |event| matches!(event, ServerEvent::RunFinished { .. }).then_some(())).await;
        let reply = test.brain.store.messages(&id).unwrap().pop().unwrap();
        (reply, test.brain.store.artifacts(&id).unwrap())
    }

    #[test]
    fn a_table_in_csv_becomes_a_sheet() {
        let table = table_of("Mes;Nota;Total\nEnero;\"Luz; \"\"gas\"\"\";5,5\nMayo;a|b;7\n").unwrap();
        assert_eq!(table, "| Mes | Nota | Total |\n|---|---|---|\n| Enero | Luz; \"gas\" | 5,5 |\n| Mayo | a\\|b | 7 |\n");
        assert!(usable(&table, Format::Sheet) && table_of("una frase").is_none());
        let (_, content) = inside("Aquí está:\n\n```csv\nMes,Total\nEnero,5\n```").unwrap();
        assert!(usable(&content, Format::Sheet), "{content}");
    }

    #[tokio::test]
    async fn a_document_written_in_the_chat_becomes_the_file() {
        let test = TestBrain::new(&[
            "No puedo generar archivos .docx.\n\n<artifact kind=\"document\" title=\"Ejemplo\"># Uno\n\nTexto</artifact>\n\nActiva el modo Agente.",
            "<artifact kind=\"document\" title=\"Ejemplo\"># Dos\n\nTexto</artifact>",
            "Aquí va.",
            "<artifact kind=\"document\" title=\"Ejemplo\"># Tres</artifact>",
        ]);
        let (reply, artifacts) = say(&test, None, "Hazme un .docx de ejemplo", ChatMode::Chat).await;
        assert_eq!(reply.error, None);
        assert_eq!((artifacts.len(), artifacts[0].kind, artifacts[0].title.as_str()), (1, ArtifactKind::Word, "Ejemplo.docx"));
        assert_eq!(reply.content, format!("Aquí lo tienes.\n\n[[artifact:{}]]", artifacts[0].id));
        let (path, bytes) = test.brain.store.file(&artifacts[0].id).unwrap().unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        assert!(crate::documents::read(&path).await.unwrap().unwrap().contains("Uno"));
        assert!(test.engine.requests.lock().unwrap()[0].system.contains("espera recibir un archivo: Word"));

        // Cambiarlo da otro Word, sin que haya que repetir el formato.
        let conversation = Some(reply.conversation_id.clone());
        let (_, artifacts) = say(&test, conversation.clone(), "Cambia el título", ChatMode::Chat).await;
        assert_eq!((artifacts.len(), artifacts[0].title.as_str()), (1, "Ejemplo (2).docx"));
        assert!(artifacts[0].content.contains("Dos") && path.exists());

        // Y pedirlo en otro formato convierte el que ya está.
        let (reply, artifacts) = say(&test, conversation.clone(), "Ahora pásamelo a PDF", ChatMode::Chat).await;
        assert_eq!(artifacts.len(), 2);
        assert_eq!(artifacts[1].kind, ArtifactKind::Pdf);
        assert!(artifacts[1].content.contains("Dos") && reply.content.starts_with("Aquí va.\n\n[[artifact:"));

        // Escribirlo de nuevo para el PDF no toca el Word.
        let (_, artifacts) = say(&test, conversation, "Hazme otro en PDF", ChatMode::Chat).await;
        assert!(artifacts.iter().any(|one| one.kind == ArtifactKind::Word && one.content.contains("Dos")));
        assert!(artifacts.iter().any(|one| one.kind == ArtifactKind::Pdf && one.content.contains("Tres")));
    }

    #[tokio::test]
    async fn a_refusal_gets_a_second_chance_and_a_question_does_not() {
        let test = TestBrain::new(&["No puedo crear archivos de Excel.", "# Gastos\n\n| A | B |\n|---|---|\n| Luz | 5 |"]);
        let (reply, artifacts) = say(&test, None, "Hazme un excel de gastos", ChatMode::Chat).await;
        assert_eq!((artifacts.len(), artifacts[0].title.as_str()), (1, "Gastos.xlsx"));
        assert!(reply.content.starts_with("Aquí lo tienes.") && reply.error.is_none());

        let test = TestBrain::new(&["¿De qué empresa es la carta?"]);
        let (reply, artifacts) = say(&test, None, "Hazme una carta en Word", ChatMode::Chat).await;
        assert!(artifacts.is_empty() && reply.error.is_none());
    }

    #[tokio::test]
    async fn several_formats_and_a_reply_without_tag() {
        let test = TestBrain::new(&["Claro:\n\n# Plan\n\n| Mes | Total |\n|---|---|\n| Enero | 5 |"]);
        let (reply, artifacts) = say(&test, None, "Hazme un plan en Word, PDF y Excel", ChatMode::Chat).await;
        let mut titles: Vec<_> = artifacts.iter().map(|artifact| artifact.title.as_str()).collect();
        titles.sort_unstable();
        assert_eq!(titles, ["Plan.docx", "Plan.pdf", "Plan.xlsx"]);
        assert!(!reply.content.contains('#') && reply.content.matches("[[artifact:").count() == 3, "{}", reply.content);
    }

    #[tokio::test]
    async fn the_agent_is_reminded_and_then_the_text_is_converted() {
        let finish = |text: &str| serde_json::json!({ "thought": "", "action": "finish", "args": { "result": text } }).to_string();
        let ok = r#"{"ok":true,"problem":""}"#;
        let create = r#"{"thought":"","action":"create_document","args":{"path":"hola.docx","content":"Hola"}}"#;
        let test = TestBrain::new(&[&finish("Es un ejemplo."), create, &finish("Hecho."), ok]);
        let (reply, artifacts) = say(&test, None, "Hazme un docx", ChatMode::Agent).await;
        assert_eq!((artifacts.len(), artifacts[0].title.as_str()), (1, "hola.docx"));
        assert!(reply.content.ends_with("]]\n\nHecho."), "{}", reply.content);

        let draft = finish("# Carta\n\nHola, Ana.");
        let test = TestBrain::new(&[&draft, &draft, ok]);
        let (reply, artifacts) = say(&test, None, "Hazme una carta en Word", ChatMode::Agent).await;
        assert_eq!((artifacts.len(), artifacts[0].title.as_str()), (1, "Carta.docx"), "{reply:?}");
        assert!(!reply.content.contains("Hola, Ana"));
    }

    /// Con un modelo de verdad: `NOVA_TEST_MODEL` es la ruta de su GGUF. Con
    /// `NOVA_TEST_ASK` se cambia lo que se pide y con `NOVA_TEST_MODES`, los
    /// modos. Se ejecuta con `cargo test -- --ignored`.
    #[cfg(feature = "local-llm")]
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "necesita un modelo descargado"]
    async fn a_local_model_delivers_the_file_it_is_asked_for() {
        use crate::brain::{Brain, BrainParts};
        let model = std::env::var("NOVA_TEST_MODEL").expect("falta NOVA_TEST_MODEL");
        let ask = std::env::var("NOVA_TEST_ASK").unwrap_or_else(|_| "Hazme un .docx de ejemplo".into());
        let modes = std::env::var("NOVA_TEST_MODES").unwrap_or_else(|_| "chat agente".into());
        let mut settings = crate::settings::Settings::default();
        settings.engine.policy = crate::settings::EnginePolicy::Local;
        settings.engine.model_path = model;
        let settings = Arc::new(std::sync::RwLock::new(settings));
        let folder = tempfile::tempdir().unwrap();
        let brain = Brain::new(BrainParts {
            data_dir: folder.path().into(),
            settings: Arc::clone(&settings),
            secrets: Arc::new(crate::secrets::Secrets::in_memory()),
            store: crate::store::Store::in_memory(),
            local: Arc::new(crate::local_engine::LocalEngine::start(settings, Arc::new(|| {})).unwrap()),
            computer: crate::computer::testing::control(&Arc::default()),
            launcher: Arc::new(crate::launcher::testing::FakeLauncher::default()),
            pages: Arc::new(crate::builder::page::NoPages),
        })
        .unwrap();
        for (name, mode) in [("chat", ChatMode::Chat), ("agente", ChatMode::Agent)] {
            if !modes.contains(name) {
                continue;
            }
            let started = std::time::Instant::now();
            let mut events = brain.subscribe();
            let id = brain.send_chat(None, &ask, mode, Default::default()).unwrap();
            loop {
                match events.recv().await {
                    Ok(ServerEvent::RunFinished { .. }) => break,
                    Ok(ServerEvent::InterventionRequested { intervention }) => {
                        println!("PREGUNTA {}", intervention.question);
                        brain.answer(&intervention.id, InterventionAnswer::Approve).unwrap();
                    }
                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(error) => panic!("{error}"),
                }
            }
            let reply = brain.store.messages(&id).unwrap().pop().unwrap();
            println!("\n##### {name}, {} s, error {:?}\n{}", started.elapsed().as_secs(), reply.error, reply.content);
            for step in brain.store.nodes_of_conversation(&id).unwrap().iter().flat_map(|node| &node.steps) {
                let output: String = step.output.clone().unwrap_or_default().chars().take(300).collect();
                println!("PASO {} {:?} {:.300}\n  -> {output}", step.tool, step.ok, step.input);
            }
            let artifacts = brain.store.artifacts(&id).unwrap();
            for artifact in &artifacts {
                println!("--- {:?} «{}»\n{:.1500}", artifact.kind, artifact.title, artifact.content);
                if artifact.kind == ArtifactKind::Sheet {
                    let (path, _) = brain.store.file(&artifact.id).unwrap().unwrap();
                    println!("{}", crate::documents::read(&path).await.unwrap().unwrap());
                }
            }
            assert!(artifacts.iter().any(|artifact| artifact.kind.is_file()), "sin archivo en modo {name}");
        }
    }
}
