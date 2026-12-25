//! La cabecera de los archivos GGUF: qué modelo es y si Nova puede usarlo.

use crate::llama_support;
use anyhow::{ensure, Context, Result};
use std::path::Path;

/// Los metadatos que interesan van antes del vocabulario, al principio.
pub(crate) const HEADER_BYTES: usize = 1 << 20;

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Header {
    pub architecture: String,
    pub experts: Option<u64>,
    pub context_length: Option<u64>,
    pub tokenizer: Option<String>,
    pub pre_tokenizer: Option<String>,
    /// Tipo de proyector, en los archivos `mmproj`.
    pub projector: Option<String>,
    /// `general.type`: «model», «adapter», «mmproj»…
    pub kind: Option<String>,
    pub embedding_length: Option<u64>,
    pub layers: Option<u64>,
    pub heads: Option<u64>,
    /// Cabezas de atención que guardan memoria, si son menos.
    pub memory_heads: Option<u64>,
    pub key_length: Option<u64>,
    pub value_length: Option<u64>,
    /// Peso de `per_layer_token_embd`.
    pub table_bytes: u64,
    /// Se han podido leer también los tensores.
    pub complete: bool,
}

impl Header {
    pub fn problem(&self) -> Option<String> {
        if !llama_support::can_chat(&self.architecture) {
            return Some(format!("Nova aún no admite este tipo de modelo ({}).", self.architecture));
        }
        let tokenizer = self.tokenizer.as_deref()?;
        let pre = self.pre_tokenizer.as_deref();
        (!llama_support::knows_tokenizer(tokenizer, pre)).then(|| {
            format!("Este modelo necesita una versión más nueva de Nova (tokenizador {}).", pre.unwrap_or(tokenizer))
        })
    }
}

impl Header {
    /// Claves y valores de todas las capas, en F16. Los modelos que no guardan
    /// todo ocupan menos: así la cuenta es prudente.
    fn token_bytes(&self) -> Option<u64> {
        let (layers, heads) = (self.layers?, self.heads.filter(|heads| *heads > 0)?);
        let shared = self.embedding_length.unwrap_or_default() / heads;
        let width = self.key_length.unwrap_or(shared).checked_add(self.value_length.unwrap_or(shared))?;
        let heads = self.memory_heads.unwrap_or(heads);
        layers.checked_mul(heads)?.checked_mul(width)?.checked_mul(2).filter(|bytes| *bytes > 0)
    }

    pub fn vision_problem(&self) -> Option<String> {
        let kind = self.projector.as_deref()?;
        (!llama_support::PROJECTORS.contains(&kind)).then(|| {
            format!("No podrá ver imágenes: su archivo de visión es de un tipo que esta versión de Nova aún no conoce ({kind}).")
        })
    }
}

/// Por qué llama.cpp no podría cargar un archivo `mmproj` ya descargado. Un
/// archivo ilegible no se juzga aquí: lo hará llama.cpp.
pub fn projector_problem(path: &Path) -> Option<String> {
    read_file_header(path).ok()?.vision_problem()
}

fn read_file_header(path: &Path) -> Result<Header> {
    use std::io::Read;
    let file = std::fs::File::open(path).context("Nova no puede abrir este archivo.")?;
    let size = file.metadata()?.len();
    let mut bytes = Vec::new();
    file.take(HEADER_BYTES as u64).read_to_end(&mut bytes).context("Nova no puede leer este archivo.")?;
    parse_header(&bytes, size)
}

/// Lo que interesa de un modelo que ha traído el usuario.
#[derive(Debug, Clone, PartialEq)]
pub struct OwnHeader {
    pub architecture: String,
    pub width: Option<u64>,
    /// Lo más que puede recordar, en tokens.
    pub context_length: Option<u64>,
    /// Lo que ocupa en memoria cada token de la conversación, en bytes.
    pub token_bytes: Option<u64>,
    /// Es la visión de otro modelo.
    pub projector: bool,
    pub problem: Option<String>,
}

pub fn read_own_header(path: &Path) -> Result<OwnHeader> {
    let header = read_file_header(path)?;
    let architecture = header.architecture.clone();
    let kind = header.kind.as_deref().unwrap_or("model");
    let problem = if kind == "adapter" {
        Some("Es un ajuste (LoRA), no un modelo entero. Fusiónalo con su modelo y expórtalo a GGUF.".into())
    } else if architecture.is_empty() {
        Some("No indica qué tipo de modelo es. Puede estar incompleto.".into())
    } else if llama_support::ARCHITECTURES.contains(&architecture.as_str()) && !llama_support::can_chat(&architecture) {
        Some(format!("Es un modelo auxiliar ({architecture}): no sirve para conversar."))
    } else {
        header.problem()
    };
    let projector = kind == "mmproj" || architecture == "clip";
    Ok(OwnHeader {
        width: header.embedding_length,
        context_length: header.context_length,
        token_bytes: header.token_bytes(),
        projector,
        problem,
        architecture,
    })
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, count: u64) -> Option<&'a [u8]> {
        let (head, tail) = self.0.split_at_checked(usize::try_from(count).ok()?)?;
        self.0 = tail;
        Some(head)
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }

    fn text(&mut self) -> Option<String> {
        let length = self.u64()?;
        Some(String::from_utf8_lossy(self.take(length)?).into_owned())
    }
}

enum Value {
    Text(String),
    Number(u64),
    Other,
}

const TEXT: u32 = 8;
const ARRAY: u32 = 9;

fn read_value(reader: &mut Reader, kind: u32) -> Option<Value> {
    let width = |kind: u32| match kind {
        0 | 1 | 7 => Some(1),
        2 | 3 => Some(2),
        4..=6 => Some(4),
        10..=12 => Some(8),
        _ => None,
    };
    Some(match kind {
        TEXT => Value::Text(reader.text()?),
        ARRAY => {
            let (inner, count) = (reader.u32()?, reader.u64()?);
            if inner == TEXT {
                for _ in 0..count {
                    let length = reader.u64()?;
                    reader.take(length)?;
                }
            } else {
                reader.take(count.checked_mul(width(inner)?)?)?;
            }
            Value::Other
        }
        // Enteros sin signo y con signo: aquí nunca son negativos.
        4 | 5 => Value::Number(reader.u32()?.into()),
        10 | 11 => Value::Number(reader.u64()?),
        _ => {
            reader.take(width(kind)?)?;
            Value::Other
        }
    })
}

/// `bytes` es solo el principio de un archivo de `size` bytes: se lee hasta
/// donde llegue.
pub(crate) fn parse_header(bytes: &[u8], size: u64) -> Result<Header> {
    let mut reader = Reader(bytes);
    ensure!(reader.take(4) == Some(b"GGUF".as_slice()), "El archivo no es un modelo GGUF.");
    let version = reader.u32().context("El modelo está incompleto.")?;
    ensure!((2..=3).contains(&version), "El modelo usa una versión de GGUF que Nova no conoce ({version}).");
    let tensors = reader.u64().context("El modelo está incompleto.")?;
    let count = reader.u64().context("El modelo está incompleto.")?;
    let mut header = Header::default();
    let mut seen = 0;
    for _ in 0..count {
        let entry = reader.text().zip(reader.u32()).and_then(|(key, kind)| Some((key, read_value(&mut reader, kind)?)));
        let Some((key, value)) = entry else { break };
        seen += 1;
        match (key.as_str(), value) {
            ("general.architecture", Value::Text(text)) => header.architecture = text,
            ("general.type", Value::Text(text)) => header.kind = Some(text),
            ("tokenizer.ggml.model", Value::Text(text)) => header.tokenizer = Some(text),
            ("clip.projector_type" | "clip.vision.projector_type", Value::Text(text)) => header.projector = Some(text),
            ("tokenizer.ggml.pre", Value::Text(text)) => header.pre_tokenizer = Some(text),
            (key, Value::Number(number)) => match key.strip_prefix(&format!("{}.", header.architecture)) {
                Some("expert_count") => header.experts = Some(number),
                Some("embedding_length") => header.embedding_length = Some(number),
                Some("block_count") => header.layers = Some(number),
                Some("attention.head_count") => header.heads = Some(number),
                Some("attention.head_count_kv") => header.memory_heads = Some(number),
                Some("attention.key_length") => header.key_length = Some(number),
                Some("attention.value_length") => header.value_length = Some(number),
                Some("context_length") => header.context_length = Some(number),
                _ => {}
            },
            _ => {}
        }
    }
    if seen == count {
        if let Some(table_bytes) = read_table(&mut reader, tensors, size) {
            header.table_bytes = table_bytes;
            header.complete = true;
        }
    }
    // Los modelos densos no escriben el número de expertos.
    header.experts = header.experts.or(header.tokenizer.is_some().then_some(0));
    Ok(header)
}

/// Lo que ocupa `per_layer_token_embd`: desde su inicio hasta el del siguiente
/// tensor. `None` si la lista de tensores está cortada.
fn read_table(reader: &mut Reader, tensors: u64, size: u64) -> Option<u64> {
    let mut starts = Vec::new();
    let mut table = None;
    for _ in 0..tensors {
        let name = reader.text()?;
        let dimensions = reader.u32()?;
        reader.take(u64::from(dimensions).checked_mul(8)?)?;
        reader.u32()?;
        let start = reader.u64()?;
        starts.push(start);
        if name == "per_layer_token_embd.weight" {
            table = Some(start);
        }
    }
    let Some(table) = table else { return Some(0) };
    let next = starts.into_iter().filter(|start| *start > table).min().unwrap_or(size);
    Some(next.saturating_sub(table))
}

#[cfg(test)]
pub mod testing {
    fn text(value: &str) -> Vec<u8> {
        [&(value.len() as u64).to_le_bytes(), value.as_bytes()].concat()
    }

    /// Principio de un GGUF con lo que Nova consulta.
    pub fn gguf(architecture: &str, pre: &str, experts: Option<u32>, table: Option<u64>) -> Vec<u8> {
        let string = |key: &str, value: &str| [text(key), 8_u32.to_le_bytes().to_vec(), text(value)].concat();
        let number = |key: &str, value: u32| {
            [text(&format!("{architecture}.{key}")), 4_u32.to_le_bytes().to_vec(), value.to_le_bytes().to_vec()]
                .concat()
        };
        // Una lista de textos y otra de números, para comprobar que se saltan.
        let words = [&9_u32.to_le_bytes()[..], &8_u32.to_le_bytes(), &1_u64.to_le_bytes()].concat();
        let numbers = [&9_u32.to_le_bytes()[..], &6_u32.to_le_bytes(), &2_u64.to_le_bytes(), &[0; 8]].concat();
        let mut entries = vec![
            string("general.architecture", architecture),
            [text("general.tags"), words, text("chat")].concat(),
            [text("general.scores"), numbers].concat(),
            number("context_length", 32_768),
            number("block_count", 32),
            number("embedding_length", 2_560),
            number("attention.head_count", 20),
            number("attention.head_count_kv", 4),
        ];
        entries.extend(experts.map(|count| number("expert_count", count)));
        entries.push(string("tokenizer.ggml.model", "gpt2"));
        entries.push(string("tokenizer.ggml.pre", pre));
        let count = entries.len() as u64;
        let tensor = |name: &str, start: u64| {
            [text(name), 1_u32.to_le_bytes().to_vec(), vec![0; 12], start.to_le_bytes().to_vec()].concat()
        };
        let mut tensors = vec![tensor("output.weight", 0)];
        if let Some(table) = table {
            tensors.push(tensor("blk.0.ffn.weight", 100 + table));
            tensors.push(tensor("per_layer_token_embd.weight", 100));
        }
        [
            b"GGUF".to_vec(),
            3_u32.to_le_bytes().to_vec(),
            (tensors.len() as u64).to_le_bytes().to_vec(),
            count.to_le_bytes().to_vec(),
            entries.concat(),
            tensors.concat(),
        ]
        .concat()
    }

    /// Principio de un `mmproj`.
    pub fn mmproj(kind: &str) -> Vec<u8> {
        let string = |key: &str, value: &str| [text(key), 8_u32.to_le_bytes().to_vec(), text(value)].concat();
        let entries = [string("general.architecture", "clip"), string("clip.vision.projector_type", kind)].concat();
        [&b"GGUF"[..], &3_u32.to_le_bytes(), &0_u64.to_le_bytes(), &2_u64.to_le_bytes(), &entries].concat()
    }
}
