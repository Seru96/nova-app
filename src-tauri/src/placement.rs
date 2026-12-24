//! Si un modelo cabe en este equipo, antes de descargarlo.
//!
//! Es una estimación por tamaños. El reparto exacto lo hace llama.cpp al cargar
//! el modelo, con la memoria libre de ese momento.

use serde::Serialize;

const GB: u64 = 1 << 30;
/// Memoria de la GPU para Windows, otros programas y los cálculos intermedios.
pub const GPU_MARGIN: u64 = GB;
/// Memoria para el contexto con el tamaño predeterminado.
const CONTEXT: u64 = GB;

/// Memoria del equipo al arrancar Nova, en bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Memory {
    pub gpu_total: u64,
    pub gpu_free: u64,
    pub ram_total: u64,
    /// La GPU usa la misma memoria que el procesador, como en Apple Silicon.
    pub unified: bool,
}

/// Lo que pesa un modelo, en bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ModelSize {
    /// Todos los archivos `.gguf` del modelo, sin el proyector de visión.
    pub weights: u64,
    /// Parte de `weights` que llama.cpp lee del disco según hace falta: la tabla
    /// `per_layer_token_embd` de Qwen4 si pasa de 4 GiB. En los demás, cero.
    pub on_disk: u64,
    pub vision: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Fit {
    /// Entero en la GPU: lo más rápido.
    Gpu,
    /// Repartido entre GPU y RAM. Va bien con los MoE; los densos van lentos.
    Shared,
    /// Solo con el procesador, porque no hay GPU.
    Cpu,
    TooBig,
}

impl Memory {
    /// RAM que puede ocupar un modelo sin ahogar el resto del equipo.
    fn ram_room(self) -> u64 {
        self.ram_total.saturating_sub((self.ram_total / 4).max(4 * GB))
    }

    pub fn fit(self, model: ModelSize) -> Fit {
        let needed = model.weights.saturating_sub(model.on_disk) + model.vision + CONTEXT;
        let ram = self.ram_room();
        if self.unified {
            return if needed <= ram { Fit::Gpu } else { Fit::TooBig };
        }
        let gpu = self.gpu_free.saturating_sub(GPU_MARGIN);
        if gpu == 0 {
            return if needed <= ram { Fit::Cpu } else { Fit::TooBig };
        }
        if needed <= gpu {
            Fit::Gpu
        } else if needed <= gpu + ram {
            Fit::Shared
        } else {
            Fit::TooBig
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PC: Memory =
        Memory { gpu_total: 8 * GB, gpu_free: 7 * GB, ram_total: 32 * GB, unified: false };
    /// Qwen4-35B-A3B UD-IQ4_XS: comprobado en un equipo como `PC`.
    const QWEN4: ModelSize =
        ModelSize { weights: 32_036_540_704, on_disk: 11_520_258_240, vision: 899_283_200 };

    #[test]
    fn a_model_goes_where_it_fits() {
        let small = ModelSize { weights: 3 * GB, ..ModelSize::default() };
        assert_eq!(PC.fit(small), Fit::Gpu);
        assert_eq!(PC.fit(QWEN4), Fit::Shared);
        assert_eq!(PC.fit(ModelSize { weights: 60 * GB, ..QWEN4 }), Fit::TooBig);
        assert_eq!(Memory { gpu_free: 0, ..PC }.fit(small), Fit::Cpu);
    }

    #[test]
    fn what_stays_on_disk_does_not_count() {
        let laptop = Memory { ram_total: 24 * GB, ..PC };
        assert_eq!(laptop.fit(QWEN4), Fit::Shared);
        assert_eq!(laptop.fit(ModelSize { on_disk: 0, ..QWEN4 }), Fit::TooBig);
    }

    #[test]
    fn unified_memory_is_counted_once() {
        let mac = Memory { gpu_total: 16 * GB, gpu_free: 16 * GB, ram_total: 16 * GB, unified: true };
        assert_eq!(mac.fit(ModelSize { weights: 6 * GB, ..ModelSize::default() }), Fit::Gpu);
        assert_eq!(mac.fit(QWEN4), Fit::TooBig);
    }
}
