//! Lo que el modelo local ya ha leído. Un agente manda en cada paso lo mismo que
//! en el anterior y un poco más: aquí se guarda para leer solo lo nuevo.

use crate::llama_text::{context_params, BATCH};
use crate::model_engine::{EngineMessage, CANCELLED};
use crate::protocol::Role;
use anyhow::{bail, Context, Result};
use llama_cpp_2::context::params::LlamaContextParams;
use llama_cpp_2::context::session::{LlamaStateSeqFlags, SeqState};
use llama_cpp_2::context::LlamaContext;
use llama_cpp_2::llama_batch::LlamaBatch;
use llama_cpp_2::model::LlamaModel;
use llama_cpp_2::token::LlamaToken;
use tokio_util::sync::CancellationToken;

const MAX_POINTS: usize = 8;
/// Una consulta suelta hasta este tamaño, como la del título del chat, se lee aparte.
const MAX_ASIDE: usize = 1_024;
const MAIN: i32 = 0;
const ASIDE: i32 = 1;

/// Un sitio de la petición al que se puede volver.
struct Point {
    at: usize,
    state: SeqState,
    /// El final de la petición. Solo sirve hasta la siguiente.
    last: bool,
}

pub struct Kept {
    context: LlamaContext<'static>,
    /// Lo que hay dentro, en orden.
    tokens: Vec<LlamaToken>,
    /// `false` en los modelos que no pueden olvidar solo el final (los híbridos y los
    /// de ventana deslizante): para volver atrás necesitan puntos guardados.
    trims: bool,
    points: Vec<Point>,
    /// Hay imágenes dentro, que no se pueden comparar: no se reutiliza.
    images: bool,
    /// Dónde se lee y se escribe ahora: en lo guardado (`MAIN`) o al lado (`ASIDE`).
    sequence: i32,
}

/// Sitios de la petición por los que se separará la siguiente, en bytes: los
/// bordes del primer mensaje del usuario y los del último.
pub fn marks(prompt: &str, messages: &[EngineMessage]) -> Vec<usize> {
    let mut found = Vec::new();
    let user = |message: &&EngineMessage| message.role != Role::Assistant && !message.text.trim().is_empty();
    // Las plantillas recortan los espacios de los bordes.
    if let Some(text) = messages.iter().find(user).map(|message| message.text.trim()) {
        found.extend(prompt.find(text).map(|at| [at, at + text.len()]).into_iter().flatten());
    }
    if let Some(text) = messages.iter().rfind(user).map(|message| message.text.trim()) {
        found.extend(prompt.rfind(text).map(|at| [at, at + text.len()]).into_iter().flatten());
    }
    found
}

fn common(a: &[LlamaToken], b: &[LlamaToken]) -> usize {
    a.iter().zip(b).take_while(|(a, b)| a == b).count()
}

impl Kept {
    /// # Safety
    /// `context`, creado con `params`, usa `model` por dentro: hay que soltar esto antes que el modelo.
    pub unsafe fn new(context: LlamaContext<'_>, model: &LlamaModel) -> Self {
        // SAFETY: solo cambia la duración, y quien llama garantiza que el modelo vive más.
        let context = unsafe { std::mem::transmute::<LlamaContext<'_>, LlamaContext<'static>>(context) };
        let trims = !model.is_hybrid() && !model.is_recurrent() && model.n_swa() == 0;
        Self { context, tokens: Vec::new(), trims, points: Vec::new(), images: false, sequence: MAIN }
    }

    /// Con sitio para una consulta suelta. Comparte la memoria con lo guardado.
    pub fn params(size: u32) -> LlamaContextParams {
        context_params(size).with_n_seq_max(2).with_kv_unified(true)
    }

    pub fn context(&mut self) -> &mut LlamaContext<'static> {
        &mut self.context
    }

    /// Lo vacía para leer una petición con imágenes.
    pub fn for_images(&mut self) -> &mut LlamaContext<'static> {
        self.forget();
        self.images = true;
        &mut self.context
    }

    /// El modelo lee también este token, que ha escrito él.
    pub fn write(&mut self, batch: &mut LlamaBatch, token: LlamaToken, position: i32) -> Result<()> {
        batch.clear();
        batch.add(token, position, &[self.sequence], true)?;
        self.context.decode(batch)?;
        if !self.images && self.sequence == MAIN {
            self.tokens.push(token);
        }
        Ok(())
    }

    /// Acaba la petición. Lo leído al lado se tira y lo guardado queda como estaba.
    pub fn finish(&mut self) {
        if self.sequence == ASIDE {
            self.sequence = MAIN;
            if !self.context.clear_kv_cache_seq(Some(ASIDE as u32), None, None).unwrap_or(false) {
                self.forget();
            }
        }
    }

    /// Una petición corta que no sigue a lo guardado, y que cabe a su lado.
    fn is_aside(&self, tokens: &[LlamaToken], room: usize) -> bool {
        !self.images
            && tokens.len() <= MAX_ASIDE
            && self.tokens.len() > 2 * tokens.len()
            && common(tokens, &self.tokens) < tokens.len() / 2
            && self.tokens.len() + tokens.len() + room < self.context.n_ctx() as usize
    }

    fn forget(&mut self) {
        self.context.clear_kv_cache();
        self.tokens.clear();
        self.points.clear();
        self.images = false;
    }

    /// Olvida lo que va detrás de los primeros `same` tokens. Devuelve cuántos quedan.
    fn rewind(&mut self, same: usize) -> usize {
        if same > 0 && same == self.tokens.len() {
            return same;
        }
        self.points.retain(|point| point.at <= same);
        let at = if self.trims { same } else { self.points.last().map_or(0, |point| point.at) };
        let restored = self.trims
            || self.points.last().is_some_and(|point| self.context.state_seq_set(&point.state, MAIN).is_ok());
        if at > 0
            && restored
            && self.context.clear_kv_cache_seq(Some(MAIN as u32), Some(at as u32), None).unwrap_or(false)
        {
            self.tokens.truncate(at);
            return at;
        }
        self.forget();
        0
    }

    /// Lee la petición y deja preparado el siguiente token. Devuelve cuánto ocupa y
    /// cuánto de ella ya estaba leído. `room` es lo que puede ocupar la respuesta.
    pub fn read(
        &mut self,
        model: &LlamaModel,
        prompt: &str,
        marks: &[usize],
        room: usize,
        cancel: &CancellationToken,
    ) -> Result<(i32, usize)> {
        let tokens = model.vocab().tokenize(prompt.as_bytes(), true, true);
        let last = tokens.len().checked_sub(1).context("petición vacía")?;
        // El último se lee siempre: de él sale la respuesta.
        let aside = self.is_aside(&tokens, room);
        self.sequence = if aside { ASIDE } else { MAIN };
        let start = if aside { 0 } else { self.rewind(common(&tokens, &self.tokens).min(last)) };
        let mut stops = Vec::new();
        if !self.trims && !aside {
            stops.extend(
                marks
                    .iter()
                    .map(|&mark| common(&model.vocab().tokenize(&prompt.as_bytes()[..mark], true, true), &tokens)),
            );
            stops.retain(|&stop| stop > start && stop <= last);
            stops.sort_unstable();
            stops.dedup();
        }
        let end = stops.last().copied();
        let mut batch = LlamaBatch::new(BATCH, 1);
        let mut at = start;
        while at < tokens.len() {
            if cancel.is_cancelled() {
                bail!(CANCELLED);
            }
            let stop = stops.iter().copied().find(|&stop| stop > at).unwrap_or(tokens.len());
            let next = stop.min(at + BATCH);
            batch.clear();
            for (position, token) in tokens.iter().enumerate().take(next).skip(at) {
                batch.add(*token, position as i32, &[self.sequence], position == last)?;
            }
            self.context.decode(&mut batch)?;
            if !aside {
                self.tokens.extend(&tokens[at..next]);
            }
            at = next;
            if stops.contains(&at) {
                self.save(at, Some(at) == end);
            }
        }
        Ok((tokens.len() as i32, start))
    }

    fn save(&mut self, at: usize, last: bool) {
        let state = match self.context.state_seq_get(MAIN, LlamaStateSeqFlags::PARTIAL_ONLY) {
            Ok(state) => state,
            // Sin el punto, la próxima vez se lee más. Nada más.
            Err(error) => return tracing::debug!(%error, "no se ha podido guardar lo leído"),
        };
        // El primero es el de las instrucciones, que sirve para cualquier petición.
        self.points.retain(|point| !point.last);
        if self.points.len() >= MAX_POINTS {
            self.points.remove(1);
        }
        self.points.push(Point { at, state, last });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_are_split_where_the_next_one_changes() {
        let messages = [EngineMessage::user(" meta "), EngineMessage::assistant("voy"), EngineMessage::user("página")];
        let prompt = "<s>sistema<u>meta<a>voy<u>página<a>";
        let found: Vec<&str> = marks(prompt, &messages).iter().map(|&at| &prompt[..at]).collect();
        assert_eq!(
            found,
            ["<s>sistema<u>", "<s>sistema<u>meta", "<s>sistema<u>meta<a>voy<u>", "<s>sistema<u>meta<a>voy<u>página"]
        );
        assert!(marks("otra cosa", &messages).is_empty());
    }

    /// Volver atrás y leer solo lo nuevo da lo mismo que leerlo todo: `NOVA_TEST_MODEL`.
    /// Se parte por los mismos sitios porque repartir la lectura de otra forma ya cambia
    /// un poco los números, también sin guardar nada.
    #[test]
    #[ignore = "necesita un modelo descargado"]
    fn reading_only_the_new_part_changes_nothing() {
        use llama_cpp_2::{llama_backend::LlamaBackend, model::params::LlamaModelParams};
        let backend = LlamaBackend::init().unwrap();
        let path = std::env::var("NOVA_TEST_MODEL").expect("falta NOVA_TEST_MODEL");
        let model = LlamaModel::load_from_file(&backend, path, &LlamaModelParams::default()).unwrap();
        // SAFETY: `model` se suelta al acabar, después de los contextos.
        let fresh = || unsafe { Kept::new(model.new_context(&backend, Kept::params(4096)).unwrap(), &model) };
        let base = "El mar es grande y azul. ".repeat(20);
        let read = |kept: &mut Kept, end: &str| {
            let start = std::time::Instant::now();
            let (all, already) =
                kept.read(&model, &format!("{base}{end}"), &[base.len()], 40, &CancellationToken::new()).unwrap();
            let logits: Vec<f32> = kept.context().candidates_ith(-1).map(|token| token.logit()).collect();
            println!("{already} de {all} ya leídos, {:.1?}", start.elapsed());
            (already, logits)
        };
        let (boats, fish) = ("Los barcos navegan despacio por la costa.", "¿Qué animales viven en el fondo?");
        let (_, alone) = read(&mut fresh(), fish);
        let mut kept = fresh();
        assert_eq!(read(&mut kept, boats).0, 0);
        for end in [fish, boats, fish] {
            // Una consulta suelta entre medias no estorba.
            let (all, already) =
                kept.read(&model, "Pon un título a este chat.", &[], 40, &CancellationToken::new()).unwrap();
            assert_eq!((kept.sequence, already), (ASIDE, 0));
            let token = kept.context().token_data_array_ith(-1).data[0].id();
            kept.write(&mut LlamaBatch::new(1, 1), token, all).unwrap();
            kept.finish();
            let (already, logits) = read(&mut kept, end);
            assert!(already > 100);
            if end == fish {
                let far = logits.iter().zip(&alone).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
                assert!(far <= if kept.trims { 1.0 } else { 0.0 }, "{far}");
            }
        }
    }
}
