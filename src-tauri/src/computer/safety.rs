//! Qué acciones de ratón y teclado se permiten, cuáles piden permiso y cuáles
//! no se hacen nunca. La idea de tres veredictos viene de Freefall (MIT).

use super::Action;
use regex::Regex;
use std::sync::LazyLock;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    Confirm(&'static str),
    Deny(&'static str),
}

struct Rule {
    reason: &'static str,
    /// Raíces de palabra, sin tildes y en minúsculas.
    stems: &'static [&'static str],
}

pub(super) const SENDS: &str = "Parece un envío o una publicación";

const RULES: &[Rule] = &[
    Rule {
        reason: "Parece una compra o un pago",
        stems: &[
            "comprar", "compra ahora", "pagar", "pago", "pedido", "suscrib", "contratar", "donar",
            "transfer", "buy", "purchase", "checkout", "pay", "order", "subscribe", "donate",
            "apple pay", "google pay", "bizum", "paypal", "finalizar compra", "finalizar la compra",
            "completar compra", "completar la compra", "reservar", "book now", "prueba grat", "free trial",
            "start trial",
        ],
    },
    Rule {
        reason: "Inicia sesión con tu cuenta",
        stems: &[
            "iniciar sesion", "inicia sesion", "log in", "login", "sign in", "continuar con google",
            "continuar con apple", "continuar con facebook", "continuar con microsoft", "continue with google",
            "continue with apple", "continue with facebook", "continue with microsoft",
        ],
    },
    Rule {
        reason: SENDS,
        stems: &[
            "enviar", "envia", "envio", "publicar", "publica", "postear", "tuitear", "responder", "send",
            "submit", "publish", "post", "tweet", "reply", "share", "compartir",
        ],
    },
    Rule {
        reason: "Parece un borrado",
        stems: &[
            "borrar", "borra", "eliminar", "elimina", "suprimir", "vaciar", "descartar", "formatear",
            "desinstalar", "restablecer", "delete", "remove", "erase", "trash", "empty", "discard",
            "format", "uninstall", "reset", "papelera",
        ],
    },
    Rule {
        reason: "Acepta condiciones o cambia permisos",
        stems: &[
            "aceptar y", "acepto", "autorizar", "permitir", "conceder", "firmar", "instalar", "agree",
            "accept", "authorize", "allow", "grant", "sign", "install", "confirm", "cerrar sesion",
            "log out", "sign out",
        ],
    },
];

const PASSWORD_TERMS: &[&str] =
    &["contrasena", "password", "passcode", "clave", "pin", "cvv", "cvc", "codigo de seguridad", "2fa", "otp"];

const CARD_TERMS: &[&str] = &[
    "numero de tarjeta", "numero de la tarjeta", "tarjeta de credito", "tarjeta de debito", "card number", "credit card",
    "debit card", "security code", "iban",
];

/// Un control que se pulsa muchas veces seguidas para avanzar.
pub(super) fn advances(name: &str) -> bool {
    let name = fold(name);
    name.chars().count() < 3
        || ["siguiente", "anterior", "next", "previous", "mas", "menos", "more", "aumentar", "reducir", "increase", "decrease"]
            .iter()
            .any(|word| has_word(&name, word))
}

/// Habla de cómo llega un paquete, no de enviar algo.
pub(super) fn is_delivery(name: &str) -> bool {
    const NOUNS: &[&str] = &["envio", "envios"];
    let name = fold(name);
    let rest: Vec<&str> =
        name.split(|c: char| !c.is_alphanumeric()).filter(|word| !NOUNS.contains(word)).collect();
    NOUNS.iter().any(|noun| has_word(&name, noun)) && judge_target(&rest.join(" ")) == Verdict::Allow
}

/// Lo que Nova no pregunta: ni el modelo ni el historial deben tener esos datos.
pub fn asks_secret(question: &str) -> bool {
    const SECRETS: &[&str] = &[
        "numero de tarjeta", "numero de la tarjeta", "numero de tu tarjeta", "datos de la tarjeta", "datos de tu tarjeta",
        "card number", "card details", "cvv", "cvc", "tu contrasena", "your password",
    ];
    let question = fold(question);
    SECRETS.iter().any(|term| has_word(&question, term))
}

/// Un campo para los datos de una tarjeta o de una cuenta.
pub(super) fn is_card(name: &str) -> bool {
    let name = fold(name);
    CARD_TERMS.iter().any(|term| has_word(&name, term))
}

/// Combinaciones que nunca se pulsan: sacan de la sesión o apagan el equipo.
const DENIED_KEYS: &[&str] = &["ctrl+alt+delete", "meta+l", "ctrl+meta+q", "meta+shift+q", "alt+meta+escape"];

const CONFIRMED_KEYS: &[(&str, &str)] = &[
    ("ctrl+enter", "Suele enviar el mensaje"),
    ("meta+enter", "Suele enviar el mensaje"),
    ("alt+f4", "Cierra la ventana"),
    ("ctrl+w", "Cierra la pestaña o la ventana"),
    ("meta+w", "Cierra la pestaña o la ventana"),
    ("ctrl+f4", "Cierra la pestaña o la ventana"),
    ("meta+q", "Cierra la aplicación"),
    ("ctrl+q", "Cierra la aplicación"),
    ("shift+delete", "Borra sin pasar por la papelera"),
    ("meta+delete", "Borra archivos"),
    ("meta+backspace", "Borra archivos"),
    ("delete", "Puede borrar lo seleccionado"),
    ("meta+r", "Abre «Ejecutar», que lanza cualquier programa"),
    ("meta+x", "Abre el menú de administración"),
];

/// Minúsculas y sin tildes, para comparar textos en español y en inglés.
pub(super) fn fold(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .map(|c| match c {
            'á' | 'à' | 'ä' | 'â' => 'a',
            'é' | 'è' | 'ë' | 'ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' => 'o',
            'ú' | 'ù' | 'ü' | 'û' => 'u',
            'ñ' => 'n',
            other => other,
        })
        .collect()
}

/// `true` si alguna palabra de `text` empieza por `stem`.
fn has_stem(text: &str, stem: &str) -> bool {
    text.match_indices(stem).any(|(at, _)| {
        !text[..at].chars().next_back().is_some_and(char::is_alphanumeric)
    })
}

fn has_word(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(at, _)| {
        !text[..at].chars().next_back().is_some_and(char::is_alphanumeric)
            && !text[at + word.len()..].chars().next().is_some_and(char::is_alphanumeric)
    })
}

pub(super) fn judge_target(target: &str) -> Verdict {
    // «Postal» no publica nada: es el código que piden las tiendas.
    // Y «Tipos de envío» habla de cómo llega un paquete.
    static DELIVERY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\b(?:tipos?|opci(?:on|ones)|gastos?|costes?|metodos?|formas?|modos?|plazos?|fechas?|direccion|informacion|detalles) del? envios?\b|\benvios? (?:gratis|gratuitos?|estandar|urgente|a domicilio)\b|\benvios? y (?:entregas?|devoluciones)\b")
            .expect("patrón fijo y probado")
    });
    let target = DELIVERY.replace_all(&fold(target).replace("postal", ""), "").into_owned();
    RULES
        .iter()
        .find(|rule| rule.stems.iter().any(|stem| has_stem(&target, stem)))
        .map_or(Verdict::Allow, |rule| Verdict::Confirm(rule.reason))
}

/// Escribe la combinación siempre igual: modificadores en orden y sin alias.
pub fn normalize_keys(keys: &str) -> String {
    let mut modifiers = Vec::new();
    let mut main = Vec::new();
    // «ctrl++» es Ctrl y la tecla «+».
    let text = fold(keys).replace(' ', "");
    let text = text.strip_suffix("++").map_or(text.clone(), |start| format!("{start}+plus"));
    for part in text.split('+').filter(|part| !part.is_empty()) {
        match part {
            "ctrl" | "control" => modifiers.push("ctrl"),
            "alt" | "option" | "opt" => modifiers.push("alt"),
            "shift" | "mayus" => modifiers.push("shift"),
            "cmd" | "command" | "win" | "windows" | "super" | "meta" => modifiers.push("meta"),
            "return" | "intro" => main.push("enter"),
            "esc" => main.push("escape"),
            "del" | "supr" => main.push("delete"),
            "spacebar" | "espacio" => main.push("space"),
            other => main.push(other),
        }
    }
    let mut all: Vec<&str> =
        ["ctrl", "alt", "meta", "shift"].into_iter().filter(|name| modifiers.contains(name)).collect();
    all.extend(main);
    all.join("+")
}

pub fn judge(action: &Action) -> Verdict {
    match action {
        Action::Look { .. }
        | Action::More
        | Action::Find { .. }
        | Action::Scroll { .. }
        | Action::Wait { .. }
        | Action::Move { .. } => Verdict::Allow,
        Action::Click { target, .. } | Action::DoubleClick { target, .. } => judge_target(target),
        // Un clic derecho solo abre un menú; lo que se elija después se juzga.
        Action::RightClick { .. } => Verdict::Allow,
        Action::Drag { target, .. } => judge_target(target),
        Action::TypeText { text, target } => {
            let place = fold(target).replace("palabra clave", "").replace("palabras clave", "");
            if PASSWORD_TERMS.iter().any(|term| has_word(&place, term)) {
                return Verdict::Deny("Nova no escribe contraseñas ni códigos: hazlo tú");
            }
            if is_card(target) {
                return Verdict::Deny("Nova no escribe datos de tarjetas ni de cuentas: hazlo tú");
            }
            if text.contains('\n') {
                return Verdict::Confirm("El texto incluye Intro y puede enviarse al escribirlo");
            }
            Verdict::Allow
        }
        Action::KeyCombo { keys, target } => {
            let keys = normalize_keys(keys);
            if DENIED_KEYS.iter().any(|denied| normalize_keys(denied) == keys) {
                return Verdict::Deny("Esa combinación bloquea o cierra la sesión");
            }
            if let Some((_, reason)) = CONFIRMED_KEYS.iter().find(|(combo, _)| normalize_keys(combo) == keys) {
                return Verdict::Confirm(reason);
            }
            // Intro acciona lo que esté enfocado: vale lo que diga el objetivo.
            if keys == "enter" || keys == "space" {
                return judge_target(target);
            }
            Verdict::Allow
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn click(target: &str) -> Verdict {
        judge(&Action::Click { x: 1, y: 1, target: target.into() })
    }

    fn keys(keys: &str, target: &str) -> Verdict {
        judge(&Action::KeyCombo { keys: keys.into(), target: target.into() })
    }

    #[test]
    fn sensitive_buttons_need_a_yes() {
        for target in [
            "botón Enviar", "Comprar ya", "Vaciar la papelera", "Pay now", "Delete file", "Sí, eliminar",
            "Publicar entrada", "Realizar pedido", "Instalar", "Finalizar compra", "Iniciar sesión", "Continuar con Google", "Confirmar dirección de envío", "botón de envío",
        ] {
            assert!(matches!(click(target), Verdict::Confirm(_)), "{target}");
        }
        for target in ["Tipos de envío para 28005", "Opciones de envío", "Envío gratis", "menú Archivo", "campo de búsqueda", "pestaña Vista", "botón Copiar", "Repaying"] {
            assert_eq!(click(target), Verdict::Allow, "{target}");
        }
    }

    #[test]
    fn combos_are_recognised_however_they_are_written() {
        assert!(matches!(keys("Control + Return", ""), Verdict::Confirm(_)));
        assert!(matches!(keys("shift+cmd+Q", ""), Verdict::Deny(_)));
        assert!(matches!(keys("Win+L", ""), Verdict::Deny(_)));
        assert!(matches!(keys("intro", "Enviar mensaje"), Verdict::Confirm(_)));
        assert_eq!(keys("ctrl+c", ""), Verdict::Allow);
        assert_eq!(keys("enter", "barra de búsqueda"), Verdict::Allow);
        assert_eq!(normalize_keys("ctrl++"), "ctrl+plus");
    }

    #[test]
    fn passwords_are_never_typed() {
        let typing = |text: &str, target: &str| {
            judge(&Action::TypeText { text: text.into(), target: target.into() })
        };
        assert!(matches!(typing("x", "campo Contraseña"), Verdict::Deny(_)));
        assert!(matches!(typing("hola\n", "chat"), Verdict::Confirm(_)));
        assert_eq!(typing("hola", "opinión"), Verdict::Allow);
        assert!(is_delivery("Envío a 28005") && !is_delivery("Enviar") && !is_delivery("Enviar con envío urgente"));
        assert!(asks_secret("¿Cuál es tu número de tarjeta para pagar?") && asks_secret("¿Cuál es tu contraseña?"));
        assert!(!asks_secret("¿Cuál es tu código postal?") && !asks_secret("¿Pagas con tarjeta de crédito?"));
    }
}
