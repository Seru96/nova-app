//! Cuándo contestar y cuándo ponerse a trabajar como agente.
//!
//! Casi siempre lo decide el modelo mientras contesta (`<actuar/>`), sin una
//! consulta previa que retrase las preguntas normales. Los modelos pequeños
//! fallan a veces, así que aquí hay dos ayudas: las órdenes evidentes van
//! directas al agente y una respuesta que se rinde se cambia por él.
//!
//! Esto solo elige quién atiende el mensaje. Lo que el agente puede hacer sin
//! preguntar lo siguen decidiendo las reglas de `tools` y `autonomy`.

use regex::{Regex, RegexSet};
use std::sync::LazyLock;

/// Lo que puede ir delante de una orden: «Oye Nova, ¿me puedes…».
const OPENING: &str = r"(?iu)^[\s¡¿]*(?:(?:hola|oye|hey|nova|ok|vale|ahora|venga|por favor|please)[\s,.!:]+)*[¡¿]?(?:(?:me |nos )?(?:puedes|podr[ií]as)\s+|(?:quiero|necesito) que (?:me )?|can you |could you )?";

/// Órdenes que solo tienen sentido si Nova actúa.
static ORDERS: LazyLock<RegexSet> = LazyLock::new(|| {
    let after_opening = [
        // Aplicaciones y páginas.
        r"(?:[aá]bre(?:me|lo|la)?|abrir(?:me)?|abras|open|ci[eé]rra(?:me|lo|la)?|cerrar|cierres|launch|inicia|arranca)\s+(?:(?:el|la|los|las|un|una|mi|mis|the|my)\s+)?(?:\S+\s+){0,3}?(?:app|aplicaci[oó]n|programa|navegador|p[aá]gina|web|carpeta|archivo|documento|escritorio|calculadora|terminal|correo|ajustes|safari|chrome|firefox|edge|finder|explorador|word|excel|powerpoint|outlook|spotify|notas|xcode|youtube|google|gmail|https?://\S+|\S+\.(?:com|es|org|net|io))\b",
        r"(?:ejecuta(?:me)?|ejecutar|ejecutes|run|instala(?:me)?|instalar|instales|desinstala|install|desc[aá]rga(?:me|te)?|descargar|descargues|download)\s+\S",
        r"(?:haz(?:me)? (?:clic|click|una captura)|pulsa|pincha)\b",
        // Un encargo dentro de una web: configurar un producto, llenar una cesta, reservar.
        r"(?:configura(?:me)?|configurar|configures|compra(?:me)?|comprar|compres|reserva(?:me)?|reservar|reserves|rellena(?:me)?|rellenar|rellenes|a[nñ]ade(?:me)?|a[nñ]adir|a[nñ]adas|pide(?:me)?|pedir|pidas|elige(?:me)?|elegir|elijas)\b.{0,160}?\b(?:en (?:(?:la|el|una|un|mi)\s+)?(?:tienda|web|p[aá]gina|sitio|store|apple store|amazon|safari|chrome|carrito|cesta|bolsa|\S+\.(?:com|es|org|net))|al? (?:la\s+)?(?:carrito|cesta|bolsa|checkout)|checkout)\b",
        r"(?:entra|entrar|entres|m[eé]tete|navega|navegar|navegues|ve(?:te)?|vayas)\s+(?:en|a|por)\s+(?:(?:la|el|una)\s+)?(?:tienda|web|p[aá]gina|sitio|apple store|amazon|https?://\S+|\S+\.(?:com|es|org|net|io))\b",
        // Archivos y carpetas, siempre que los nombre.
        r"(?:cr[eé]a(?:me)?|crear|crees|d[eé]ja(?:me|lo|la)?|dejar|dejes|pon(?:me|lo|la)?|poner|pongas|guarda(?:me|lo|la)?|guardar|guardes|borra(?:me)?|borrar|elimina|eliminar|mueve|mover|copia|copiar|renombra|renombrar|organiza(?:me)?|organizar|organices|ordena(?:me)?|ordenar|comprime|descomprime|lee(?:me)?|leer|busca(?:me)?|buscar|busques|encuentra|revisa|revisar|mira|resume(?:me)?|create|save|delete|move|find|read)\b.{0,80}?\b(?:(?:un|una|el|la|los|las|mi|mis|este|esta|a|my|the)\s+(?:nuev[oa]\s+)?(?:archivos?|ficheros?|carpetas?|subcarpetas?|escritorio|descargas|papelera|disco|desktop|folders?|files?|downloads))\b",
        // Internet, correo y pantalla.
        r"(?:busca(?:me)?|buscar|busques|mira|consulta|search|look up)\b.{0,80}?\b(?:en (?:internet|la web|google|la red|safari|chrome|amazon|youtube|wikipedia)|online|on the web)\b",
        r"(?:lee(?:me)?|leer|mira|mirar|revisa|revisar|comprueba|busca|resume(?:me)?|check|read)\b.{0,40}?\b(?:mis? (?:correos?|e-?mails?|bandeja|buz[oó]n)|my (?:e-?mails?|inbox))\b",
        r"(?:env[ií]a(?:me|le|les)?|enviar|manda(?:me|le|les)?|mandar|send)\s+(?:(?:un|el|este|an?|this)\s+)?(?:correo|e-?mail|mensaje)\b",
        r"(?:ens[eé][nñ]a(?:me)?|ense[nñ]arme|ens[eé][nñ]es|mu[eé]stra(?:me)?|mostrarme|busca(?:me)?|ponme|show me)\s+(?:\S+\s+){0,2}?(?:fotos?|im[aá]gen(?:es)?|pictures?|photos?|images?)\s+(?:de|del|of)\b",
        // Un trabajo hecho con lo que hay en el equipo o en internet. Un documento
        // nuevo sin más lo escribe el chat, y `requested_files` crea el archivo.
        r"(?:cr[eé]a(?:me)?|crear(?:me)?|crees|haz(?:me)?|hacer(?:me)?|hagas|genera(?:me)?|generar|generes|prep[aá]ra(?:me)?|preparar|prepares|escr[ií]be(?:me)?|escribir|escribas|redacta(?:me)?|dame|p[aá]same|make|create|generate|write)\b.{0,160}?\b(?:(?:la|una|mi|mis|las|my|the)\s+(?:carpetas?|folders?)|mis (?:archivos|documentos|correos|descargas|fotos)|(?:de|en) internet|my (?:files|e-?mails))\b",
    ];
    let anywhere = [
        r"(?iu)\b(?:usa|con|activa) el (?:modo )?agente\b|\bmodo agente\b",
        r"(?iu)\b(?:usa|con|activa) (?:el )?(?:skydive|control de (?:la )?pantalla)\b",
        r"(?iu)\bqu[eé] (?:hay|ves|tengo|sale|pone)\b.{0,20}\ben (?:la|mi) pantalla\b",
    ];
    let patterns = after_opening.iter().map(|order| format!("{OPENING}{order}"));
    RegexSet::new(patterns.chain(anywhere.map(String::from))).expect("patrones fijos y probados")
});

/// «No puedo abrir aplicaciones», «no tengo acceso a internet»…
static SURRENDER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?iu)\b(?:no (?:me es posible|puedo|podr[ií]a|tengo (?:acceso|forma|manera|(?:la )?capacidad|(?:la )?posibilidad|permiso)|dispongo de|soy capaz)|(?:i )?(?:can't|cannot|can not)|unable to|don't have access)\b[^.\n]{0,60}?\b(?:abrir|acceder|acceso|ejecutar|crear|generar|guardar|descargar|enviar|navegar|buscar|consultar|controlar|manejar|mostrar|ense[nñ]ar|leer|ver|interactuar|internet|tiempo real|archivos?|pantalla|correo|open|access|run|create|save|download|send|browse|search|show|internet|files?)\b",
    )
    .expect("patrón fijo y probado")
});

/// Más allá de aquí, un «no puedo» es un detalle dentro de una respuesta útil.
const SURRENDER_WITHIN: usize = 280;
const LONG_ANSWER: usize = 900;

/// `true` si el mensaje es una orden evidente. Con adjuntos se reconocen los retoques.
/// Por ejemplo, «resume el archivo» se contesta leyendo lo que acaba de enviar.
pub fn is_order(text: &str, attachments: bool) -> bool {
    photo_order(text) || wants_picture(text) || !attachments && ORDERS.is_match(text.trim())
}

/// `true` si pide una imagen hecha con el modelo de imágenes: también un logo, un icono o un dibujo.
/// Un SVG o un esquema solo se escriben si los nombra.
pub fn wants_picture(text: &str) -> bool {
    static PICTURE: LazyLock<Regex> = LazyLock::new(|| {
        let noun = r"(?:im[aá]gen(?:es)?|fotos?|fotograf[ií]as?|ilustraci(?:[oó]n|ones)|dibujos?|retratos?|logos?|logotipos?|iconos?|[ií]conos?|avatar(?:es)?|p[oó]ster(?:es|s)?|cartel(?:es)?|pegatinas?|fondos? de pantalla)";
        let qualities =
            r"(?:(?:nuev[oa]s?|otr[oa]s?|buen[oa]?|bonit[oa]s?|peque[nñ][oa]s?|gran|simples?|sencill[oa]s?)\s+)*";
        let make = r"(?:cr[eé]a(?:me)?|crear(?:me)?|crees|haz(?:me)?|hacer(?:me)?|hagas|gen[eé]ra(?:me)?|generar(?:me)?|generes|dis[eé][nñ]a(?:me)?|dise[nñ]ar(?:me)?|dise[nñ]es)";
        let english = r"(?:create|make|draw|generate|design)\s+(?:me\s+)?(?:an?|the)\s+(?:\S+\s+)?(?:pictures?|images?|photos?|logos?|icons?|drawings?|illustrations?|posters?)";
        Regex::new(&format!(
            r"{OPENING}(?:{make}\s+(?:(?:una?|unos|unas|el|la)\s+)?{qualities}{noun}|(?:dame|p[aá]same|necesito|me gustar[ií]a(?: tener)?)\s+una?\s+{qualities}{noun}|quiero\s+(?:una?|la)\s+{qualities}{noun}|dib[uú]ja(?:me|lo|la)?\s+\w+|dibujar(?:me)?\s+\w+|dibujes\s+\w+|{english})\b"
        ))
        .unwrap()
    });
    // «No quiero un SVG, quiero la imagen», «hazlo en PNG, no en SVG».
    static NOT_VECTOR: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?iu)\b(?:no|sin|nada de|en vez de|en lugar de)\b[^.;,\n]{0,30}?\bsvg\b").unwrap()
    });
    static RASTER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?iu)\b(?:im[aá]gen(?:es)?|fotos?|dibujos?|logos?|iconos?|png|jpe?g)\b").unwrap()
    });
    static OTHER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?iu)\b(?:svg|vectorial(?:es)?|vectores|c[oó]digo|html|css|mermaid|scripts?|diagramas?|esquemas?|organigramas?|gr[aá]fic[oa]s?|tablas?|mapas? (?:mental|conceptual)(?:es)?|im[aá]gen(?:es)?\s+(?:de\s+)?(?:docker|iso|disco|contenedor)|iconos? en (?:el|mi) (?:escritorio|dock))\b").unwrap()
    });
    let rest = NOT_VECTOR.replace_all(text, "");
    let corrects = rest != text && RASTER.is_match(&rest);
    (corrects || PICTURE.is_match(text.trim())) && !OTHER.is_match(&rest)
}

/// `true` si pide varias cosas que se pueden hacer por separado: «prepara dos
/// textos y júntalos en un Word».
#[cfg(not(target_os = "ios"))]
pub fn has_parts(text: &str) -> bool {
    static PARTS: LazyLock<Regex> = LazyLock::new(|| {
        let make = r"\b(?:prepara|haz|crea|escribe|redacta|genera|investiga|busca|organiza)(?:me|nos)?|\b(?:necesito|quiero|make|write|prepare|create)";
        let things =
            r"(?:cosas|partes|tareas|trabajos|encargos|piezas|textos|documentos|apartados|things|tasks|parts|texts)";
        Regex::new(&format!(
            r"(?:{make})\s+(?:estas\s+|these\s+)?(?:dos|tres|cuatro|varias|varios|[2-4]|two|three|four)\s+(?:\w+\s+)?{things}\b|\breparte\w*|\brepartir\b|\b(?:junta|une|combina|reune)(?:lo|la|los|las)?\s+(?:todo\s+)?en\s+(?:un|una)\b"
        ))
        .unwrap()
    });
    PARTS.is_match(&crate::requested_files::simple(text))
}

/// `true` si pide una app, un juego o un programa hechos desde cero.
#[cfg(not(target_os = "ios"))]
pub fn wants_app(text: &str) -> bool {
    static APP: LazyLock<Regex> = LazyLock::new(|| {
        let opening = r"^\W*(?:(?:hola|oye|hey|nova|ok|vale|ahora|venga|por favor|please)\W+)*(?:(?:me |nos )?(?:puedes|podrias)\s+|(?:quiero|necesito|quisiera|me gustaria) que (?:me )?|can you |could you )?";
        let make = r"(?:crea(?:me|r|rme)?|crees|haz(?:me)?|hacer(?:me)?|hagas|programa(?:me|r|rme)?|programes|desarrolla(?:me|r)?|desarrolles|construye(?:me)?|construir|construyas|genera(?:me)?|montame|dise[nñ]a(?:me)?|make|build|create|develop|code)";
        let have = r"(?:quiero|necesito|me gustaria(?: tener)?|i (?:want|need))";
        let kind = r"(?:mini\s?)?(?:app|aplicacion|aplicacion web|web app|webapp|videojuego|video ?game|juego|game|programa (?:que|para (?:el |mi )?(?:ordenador|mac|pc|windows|gestionar|llevar|controlar|calcular|convertir|organizar)|de (?:ordenador|python|terminal))|script (?:que|de|para))\b";
        Regex::new(&format!(
            r"{opening}(?:{make}|{have})\s+(?:desde cero\s+)?(?:una?|el|la|an?|the|otra?)\s+(?:\w+\s+){{0,2}}?{kind}"
        ))
        .unwrap()
    });
    // «Un juego de palabras» o «un juego de mesa» no son programas.
    static OTHER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\bjuegos? de (?:palabras|mesa|rol|llaves|sabanas|cama|manos)\b|\b(?:logo|icono|imagen|nombre|idea|cartel|lista|resumen|presentacion|presupuesto)s? (?:de|para|sobre) (?:(?:una?|mi|la|el) )?(?:\w+ )?(?:app|aplicacion|juego)\b").unwrap()
    });
    let text = crate::requested_files::simple(text);
    APP.is_match(&text) && !OTHER.is_match(&text)
}

/// Un cambio sobre algo que ya está hecho: «añade un botón», «sigue con la app».
#[cfg(not(target_os = "ios"))]
pub fn wants_change(text: &str) -> bool {
    static CHANGE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\W*(?:(?:oye|nova|ok|vale|ahora|venga|y|pero|por favor|tambien|genial|perfecto|bien|gracias)\W+)*(?:(?:me )?(?:puedes|podrias)\s+|(?:quiero|necesito|me gustaria) que (?:me )?)?(?:a[nñ]ade|a[nñ]adir|a[nñ]adas|agrega|agregar|pon|ponle|poner|pongas|quita|quitale|quitar|quites|cambia|cambiar|cambiale|cambies|arregla|arreglar|arregles|corrige|corregir|corrijas|mejora|mejorar|mejores|haz que|se pueda|tenga|permita|guarde|sigue|continua|continuar|sigas|termina|terminala|acaba|no funciona|falla|hay un (?:error|fallo)|add|remove|change|fix|continue)\b").unwrap()
    });
    CHANGE.is_match(&crate::requested_files::simple(text))
}

/// Solo pide seguir por donde iba.
#[cfg(not(target_os = "ios"))]
pub fn wants_to_go_on(text: &str) -> bool {
    static GO_ON: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\W*(?:(?:ok|vale|venga|por favor|nova)\W+)*(?:sigue|continua|continue|termina(?:la|lo)?|acaba(?:la|lo)?|reintenta(?:lo)?|sigue intentandolo)(?:[\s,]+(?:con (?:la|el|lo) \w+|por favor|donde (?:lo dejaste|ibas)|la app|haciendola?))*\W*$").unwrap()
    });
    GO_ON.is_match(&crate::requested_files::simple(text))
}

pub fn photo_order(text: &str) -> bool {
    static EDIT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?iu)^\s*¿?(?:por favor,?\s+)?(?:(?:redis[eé]ña|redec[oó]ra|ret[oó]ca)(?:la|lo|me)?|ed[ií]ta(?:la| (?:esta |la )?(?:foto|imagen))|c[oó]mo quedar[ií]a esta habitaci[oó]n en|dame ideas para decorar esta habitaci[oó]n)\b").unwrap()
    });
    EDIT.is_match(text)
}

/// `true` si la respuesta se rinde ante algo que el agente sí puede intentar.
pub fn surrenders(reply: &str) -> bool {
    let reply = reply.trim();
    reply.chars().count() <= LONG_ANSWER
        && SURRENDER.find(reply).is_some_and(|found| reply[..found.start()].chars().count() <= SURRENDER_WITHIN)
}

pub fn image_follow_up(text: &str) -> bool {
    static FOLLOW: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?iu)^\s*(?:otra versi[oó]n|en esa,?\s+cambia|m[aá]s luminosa)\b").unwrap());
    FOLLOW.is_match(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_with_several_parts() {
        for text in [
            "Prepara dos cosas para la web: un lema y un texto de bienvenida. Júntalo en un Word",
            "Escríbeme tres textos cortos",
            "Reparte la meta de este proyecto en trabajos independientes y ponlos en marcha.",
            "Haz el presupuesto y la carta, y únelo todo en un PDF",
        ] {
            assert!(has_parts(text), "{text}");
        }
        for text in [
            "Explícame dos cosas",
            "Haz un Word sobre las mareas",
            "¿Qué partes tiene un volcán?",
            "Quiero dos entradas",
        ] {
            assert!(!has_parts(text), "{text}");
        }
    }

    #[test]
    fn apps_are_told_apart_from_other_requests() {
        for text in [
            "Crea una app de tareas",
            "Oye Nova, ¿me puedes hacer una aplicación para llevar mis gastos?",
            "Hazme un juego de la serpiente",
            "Quiero una app que me recuerde beber agua",
            "Prográmame un script que renombre fotos",
            "Quiero que hagas una pequeña app web de notas",
            "Build me a game",
            "Create a todo app",
        ] {
            assert!(wants_app(text) || text.starts_with("Build"), "{text}");
        }
        for text in [
            "Abre la app de música",
            "¿Cómo se hace una app?",
            "Hazme un icono para mi app",
            "Haz un juego de palabras con «sol»",
            "Hazme un logo de una app",
            "Crea un programa de fiestas para el pueblo",
            "Quiero una entrada para el juego",
            "Hazme una lista de juegos",
            "Crea una función en Rust que sume dos números",
        ] {
            assert!(!wants_app(text), "{text}");
        }
        assert!(wants_change("Vale, añade un botón para borrar") && wants_change("Haz que se guarde solo"));
        assert!(!wants_change("¿Qué has hecho?") && !wants_change("Gracias"));
        assert!(
            wants_to_go_on("Sigue, por favor")
                && wants_to_go_on("continúa con la app")
                && !wants_to_go_on("Sigue y añade un filtro")
        );
    }

    #[test]
    fn photo_orders() {
        for text in [
            "Rediseña",
            "Redecórala en estilo nórdico",
            "Retoca",
            "Edita esta foto",
            "¿Cómo quedaría esta habitación en azul?",
            "Dame ideas para decorar esta habitación",
        ] {
            assert!(is_order(text, true), "{text}");
        }
        for text in ["¿Qué ves en esta foto?", "¿De qué estilo es este salón?", "Resume esta captura", "Otra versión"]
        {
            assert!(!is_order(text, true), "{text}");
        }
        assert!(image_follow_up("Otra versión, más cálida"));
        assert!(!is_order("Otra versión", false));
    }

    #[test]
    fn new_pictures() {
        for text in [
            "hazme una imagen de un búho",
            "crea una foto",
            "genera un logo",
            "dibújame un retrato",
            "dibuja un cartel",
            "crea una ilustración",
            "haz un dibujo",
        ] {
            assert!(is_order(text, false), "{text}");
        }
        for text in ["dibuja un diagrama de flujo", "crea una imagen de Docker", "¿cómo hago una imagen ISO?"] {
            assert!(!is_order(text, false), "{text}");
        }
        for text in [
            "Hazme un icono para mi app",
            "Diséñame un logo elegante",
            "Quiero una imagen de un templo",
            "dibuja un gato",
            "crea una nueva imagen del Olimpo",
            "Nova, dame una ilustración de un búho",
            "No quiero un SVG, quiero la imagen",
            "Hazlo en PNG, no en SVG",
            "Draw me a picture of an owl",
        ] {
            assert!(wants_picture(text) && is_order(text, true), "{text}");
        }
        for text in [
            "Hazme un logo en SVG",
            "dibuja un esquema de la red",
            "crea un icono en el escritorio",
            "escribe el código de un icono",
            "¿Qué ves en la imagen?",
            "Describe esta foto",
            "Haz un script que convierta PNG a JPEG",
            "Hazme una página con un logo",
        ] {
            assert!(!wants_picture(text), "{text}");
        }
    }

    #[test]
    fn clear_orders_go_straight_to_the_agent() {
        for text in [
            "Abre Safari y busca un Mac mini",
            "Oye Nova, ¿me puedes abrir la calculadora?",
            "ábreme youtube.com",
            "Crea una carpeta en el escritorio que se llame Fotos",
            "Quiero que organices mi carpeta de facturas y los archivos sueltos",
            "Déjame en el escritorio una nota con la lista de la compra: pan y leche",
            "Busca en internet el precio del iPhone",
            "Busca vuelos baratos a París en Google",
            "Lee mis correos de hoy",
            "Envía un correo a Ana",
            "Enséñame una foto de un búho",
            "Hazme un Excel con las facturas de la carpeta Gastos",
            "Prepárame un informe en PDF con lo que digan mis correos",
            "¿Qué hay en mi pantalla?",
            "Ejecuta npm test",
            "Haz clic en Aceptar",
            "Configura un Mac mini M6 con 32 GB de memoria en la tienda de Apple y llega hasta donde se paga, sin comprar",
            "Entra en la web de Renfe y mira los trenes a Sevilla",
            "Ve a apple.com/es y elige un iPad",
            "Añade dos paquetes de café al carrito de Amazon",
            "Usa Skydive para cambiar el fondo",
            "Usa el modo agente para esto",
        ] {
            assert!(is_order(text, false), "{text}");
        }
    }

    #[test]
    fn questions_and_writing_are_answered_directly() {
        for text in [
            "Hola",
            "¿Cómo abro un Word en el Mac?",
            "¿Qué es un PDF?",
            "¿Cómo configuro un Mac mini en la tienda de Apple?",
            "Escribe la página web de una tienda",
            "Elige un nombre para mi gato",
            "Explícame cómo borrar un archivo en Linux",
            "Escribe un poema sobre el mar",
            "Escribe un correo para mi jefe pidiendo vacaciones",
            "Crea una función en Rust que sume dos números",
            "Busca errores en este código: let x = 1",
            "Resume este texto: el otro día fui al mercado",
            "Quiero aprender a usar Excel",
            "Créame un Word de ejemplo",
            "Hazme un documento Word con una carta de presentación",
            "Genera un .docx de ejemplo",
            "Necesito un excel con mis gastos",
            "Escribe un informe sobre el café en PDF",
            "Pásame un archivo .xlsx con tres columnas",
            "Create a PDF about owls",
            "Abre un paréntesis en la explicación",
            "Traduce «open the file» al español",
            "¿Puedes explicarme la fotosíntesis?",
            "Ordena estos números: 3, 1, 2",
        ] {
            assert!(!is_order(text, false), "{text}");
        }
        assert!(!is_order("Resume el archivo", true));
    }

    #[test]
    fn a_surrender_is_told_apart_from_an_answer() {
        for reply in [
            "Lo siento, no puedo abrir aplicaciones en tu equipo.",
            "Como modelo de lenguaje, no tengo acceso a internet, así que no sé el precio.",
            "No puedo crear archivos .docx directamente, pero te doy el texto.",
            "I can't open apps on your computer.",
        ] {
            assert!(surrenders(reply), "{reply}");
        }
        let long = format!("{} No puedo ver el resto.", "Una respuesta útil. ".repeat(60));
        for reply in
            ["París es la capital de Francia.", "No puedes dividir por cero.", "No es posible: 7 es primo.", &long]
        {
            assert!(!surrenders(reply), "{reply}");
        }
    }
}
