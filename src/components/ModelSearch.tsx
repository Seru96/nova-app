import { ChevronDown, Download, ExternalLink, Search } from "./icons";
import { useEffect, useRef, useState } from "react";
import { api } from "../lib/api";
import { compactNumber, computerSizes, fitText, formatGigabytes, parameterText, phoneSizes, type SizeFilter, usualSize } from "../lib/models";
import type { FoundModel, Hardware, ModelDetails, ModelFit, ModelRange, ModelSearch as Reply, ModelSort } from "../lib/protocol";
import { errorText, useStore } from "../store";
import { Button, inputClass, Spinner, timeAgo } from "./ui";

const sorts: Record<ModelSort, string> = {
  trending: "Populares ahora",
  downloads: "Más descargados",
  newest: "Más recientes",
};

const fitColor: Record<ModelFit, string> = {
  gpu: "text-good",
  shared: "text-ink",
  cpu: "text-warn",
  too_big: "text-bad",
};

/** Dónde se busca y adónde van las descargas. */
interface Place {
  id: "computer" | "device";
  name: string;
  /** Orden al abrirlo. */
  sort: ModelSort;
  sizes: SizeFilter[];
  search: (text: string, sort: ModelSort, range: ModelRange) => Promise<Reply>;
  details: (repo: string) => Promise<ModelDetails>;
  install: (repo: string, variant: string) => Promise<unknown>;
  hardware: (hardware: Hardware) => string;
  fit: (fit: ModelFit, mixture: boolean) => string;
  /** Dónde se sigue la descarga. */
  started: string;
}

const computer: Place = {
  id: "computer",
  name: "este equipo",
  sort: "trending",
  sizes: computerSizes,
  search: api.searchModels,
  details: api.modelDetails,
  install: api.installFoundModel,
  hardware: hardwareText,
  fit: fitText,
  started: "Descarga iniciada. Puedes seguirla en «Modelos locales».",
};

/** El propio iPhone o iPad. */
export function phonePlace(device: string): Place {
  return {
    id: "device",
    name: `este ${device}`,
    // Entre los pequeños, lo popular del día son sobre todo experimentos.
    sort: "downloads",
    sizes: phoneSizes,
    search: api.deviceSearchModels,
    details: api.deviceModelDetails,
    install: api.deviceInstallModel,
    hardware: ({ ram_total, disk_free }) =>
      `Nova puede usar ${formatGigabytes(ram_total)} de memoria y quedan ${formatGigabytes(disk_free)} libres.`,
    fit: (fit) => (fit === "too_big" ? `No cabe en este ${device}` : `Cabe en este ${device}`),
    started: "Descarga iniciada. Deja Nova abierta hasta que termine.",
  };
}

/** Busca en Hugging Face modelos que funcionen en el equipo del Nodo Cerebro o en este dispositivo. */
export function ModelSearch({ place = computer, onInstalled }: { place?: Place; onInstalled: () => Promise<void> }) {
  const requested = useStore((state) => state.findingModels === place.id);
  const [open, setOpen] = useState(requested);
  const [text, setText] = useState("");
  const [sort, setSort] = useState<ModelSort>(place.sort);
  const [size, setSize] = useState(0);
  const [reply, setReply] = useState<Reply | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [selected, setSelected] = useState<string | null>(null);
  const sequence = useRef(0);
  const box = useRef<HTMLDivElement>(null);

  const search = async (query: string, order: ModelSort, filter: number) => {
    const current = ++sequence.current;
    setLoading(true);
    setError(null);
    setSelected(null);
    try {
      const found = await place.search(query, order, place.sizes[filter]?.range ?? {});
      if (current === sequence.current) setReply(found);
    } catch (failure) {
      if (current === sequence.current) {
        setReply(null);
        setError(errorText(failure));
      }
    } finally {
      if (current === sequence.current) setLoading(false);
    }
  };

  useEffect(() => {
    if (open) void search(text, sort, size);
    return () => {
      sequence.current += 1;
    };
  }, [open]);

  useEffect(() => {
    if (!requested) return;
    setOpen(true);
    box.current?.scrollIntoView({ block: "start" });
    useStore.setState({ findingModels: null });
  }, [requested]);

  if (!open) {
    return (
      <div ref={box}>
        <Button icon={<Search size={16} />} onClick={() => setOpen(true)}>
          Buscar más modelos
        </Button>
      </div>
    );
  }

  return (
    <div ref={box} className="min-w-0 scroll-mt-4 space-y-4">
      <div>
        <h3 className="text-sm font-semibold text-ink">Buscar más modelos</h3>
        <p className="mt-1 text-sm text-soft">
          Lista en directo de Hugging Face, solo con los que Nova puede usar en {place.name}.
          {reply && ` ${place.hardware(reply.hardware)}`}
        </p>
      </div>

      <form
        className="flex flex-wrap gap-2"
        onSubmit={(event) => {
          event.preventDefault();
          void search(text, sort, size);
        }}
      >
        <input
          type="search"
          value={text}
          aria-label="Nombre del modelo"
          placeholder="Qwen, Gemma, Mistral…"
          autoCapitalize="none"
          spellCheck={false}
          onChange={(event) => setText(event.target.value)}
          className={`${inputClass} min-w-40 flex-1`}
        />
        <select
          value={sort}
          aria-label="Orden"
          onChange={(event) => {
            const order = event.target.value as ModelSort;
            setSort(order);
            void search(text, order, size);
          }}
          className={`${inputClass} w-auto!`}
        >
          {Object.entries(sorts).map(([value, label]) => (
            <option key={value} value={value}>{label}</option>
          ))}
        </select>
        <select
          value={size}
          aria-label="Tamaño"
          onChange={(event) => {
            const filter = Number(event.target.value);
            setSize(filter);
            void search(text, sort, filter);
          }}
          className={`${inputClass} w-auto!`}
        >
          {place.sizes.map(({ label }, index) => (
            <option key={label} value={index}>{label}</option>
          ))}
        </select>
        <Button type="submit" icon={<Search size={16} />}>Buscar</Button>
      </form>

      {loading && <Spinner label="Buscando modelos…" />}
      {error && <p role="alert" className="text-sm break-words text-bad">{error}</p>}
      {reply && !loading && (
        <>
          {reply.results.length === 0 ? (
            <p className="text-sm text-soft">No hay modelos compatibles con esa búsqueda. Prueba con otro nombre{size > 0 && " o con otro tamaño"}.</p>
          ) : (
            <ul className="divide-y divide-line border-y border-line">
              {reply.results.map((model) => (
                <Result
                  key={model.repo}
                  place={place}
                  model={model}
                  open={selected === model.repo}
                  onToggle={() => setSelected(selected === model.repo ? null : model.repo)}
                  onInstalled={onInstalled}
                />
              ))}
            </ul>
          )}
          <Hidden reply={reply} place={place} />
        </>
      )}
    </div>
  );
}

function hardwareText(hardware: Hardware): string {
  const ram = `${formatGigabytes(hardware.ram_total)} de ${hardware.unified ? "memoria" : "RAM"}`;
  const gpu = !hardware.unified && hardware.gpu_total > 0 ? `${formatGigabytes(hardware.gpu_total)} de gráfica, ` : "";
  return `Tiene ${gpu}${ram} y ${formatGigabytes(hardware.disk_free)} libres en el disco.`;
}

function Hidden({ reply, place }: { reply: Reply; place: Place }) {
  const parts = [
    reply.unsupported > 0 && `${reply.unsupported} que Nova no puede usar`,
    reply.too_big > 0 && `${reply.too_big} demasiado grandes para ${place.name}`,
  ].filter(Boolean);
  if (parts.length === 0) return null;
  return <p className="text-xs text-soft">Se han ocultado {parts.join(" y ")}.</p>;
}

function Result({ place, model, open, onToggle, onInstalled }: {
  place: Place;
  model: FoundModel;
  open: boolean;
  onToggle: () => void;
  onInstalled: () => Promise<void>;
}) {
  const facts = [
    model.author,
    model.parameters !== null && `unos ${formatGigabytes(usualSize(model.parameters))}`,
    model.parameters !== null && parameterText(model.parameters),
    model.mixture && "mezcla de expertos",
    model.vision && place.id === "computer" && "pensado para ver imágenes",
    `${compactNumber(model.downloads)} descargas`,
    model.created_at && timeAgo(model.created_at),
  ].filter(Boolean);
  return (
    <li>
      <button type="button" aria-expanded={open} onClick={onToggle} className="-mx-2 flex w-[calc(100%+1rem)] items-center gap-3 rounded-lg px-2 py-3 text-left hover:bg-hover">
        <span className="min-w-0 flex-1">
          <span className="block text-sm font-semibold break-words">{model.name}</span>
          <span className="block text-xs leading-5 break-words text-soft">{facts.join(" · ")}</span>
          <span className={`block text-xs leading-5 ${model.fit ? fitColor[model.fit] : "text-soft"}`}>
            {model.fit ? place.fit(model.fit, model.mixture) : "Ábrelo para ver qué versiones caben"}
          </span>
        </span>
        <ChevronDown size={18} className={`shrink-0 text-soft ${open ? "rotate-180" : ""}`} aria-hidden />
      </button>
      {open && <Variants place={place} repo={model.repo} onInstalled={onInstalled} />}
    </li>
  );
}

function Variants({ place, repo, onInstalled }: { place: Place; repo: string; onInstalled: () => Promise<void> }) {
  const attempt = useStore((state) => state.attempt);
  const notify = useStore((state) => state.notify);
  const [details, setDetails] = useState<ModelDetails | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [all, setAll] = useState(false);
  const [starting, setStarting] = useState(false);

  useEffect(() => {
    let stopped = false;
    place.details(repo).then(
      (found) => !stopped && setDetails(found),
      (failure: unknown) => !stopped && setError(errorText(failure)),
    );
    return () => {
      stopped = true;
    };
  }, [place, repo]);

  if (error) return <p role="alert" className="pb-4 text-sm break-words text-bad">{error}</p>;
  if (!details) return <div className="pb-4"><Spinner label="Comprobando las versiones…" /></div>;

  const install = async (variant: string) => {
    setStarting(true);
    const started = await attempt(async () => {
      await place.install(repo, variant);
      return true;
    });
    if (started) {
      notify("info", place.started);
      await onInstalled();
    }
    setStarting(false);
  };

  const usable = details.variants.filter((variant) => variant.fit !== "too_big");
  const recommended = usable.filter((variant) => variant.recommended);
  const shown = all || recommended.length === 0 ? usable : recommended;
  const link = `https://huggingface.co/${repo}`;
  return (
    <div className="space-y-3 pt-2 pb-4">
      {details.problem ? (
        <p role="alert" className="text-sm text-bad">{details.problem}</p>
      ) : usable.length === 0 ? (
        <p className="text-sm text-soft">Ninguna versión de este modelo cabe en {place.name}.</p>
      ) : (
        <ul className="space-y-3">
          {shown.map((variant) => (
            <li key={variant.id} className="flex flex-wrap items-center justify-between gap-3">
              <div className="min-w-0 flex-1">
                <p className="text-sm font-medium break-words">
                  {variant.name}
                  {variant.recommended && <span className="font-normal text-good"> · Recomendada</span>}
                </p>
                <p className="text-xs leading-5 text-soft">
                  {formatGigabytes(variant.size_bytes)} de descarga ·{" "}
                  <span className={fitColor[variant.fit]}>{place.fit(variant.fit, details.mixture)}</span>
                </p>
                {variant.on_disk_bytes > 0 && (
                  <p className="text-xs leading-5 text-soft">
                    Lee {formatGigabytes(variant.on_disk_bytes)} del SSD cuando los necesita, sin ocupar memoria.
                  </p>
                )}
                {variant.no_space && <p className="text-xs leading-5 text-bad">No queda sitio libre.</p>}
              </div>
              <Button
                icon={<Download size={16} />}
                disabled={variant.no_space || starting}
                aria-label={`Descargar ${details.name} ${variant.name}`}
                onClick={() => install(variant.id)}
              >
                Descargar
              </Button>
            </li>
          ))}
        </ul>
      )}
      {details.problem ? null : details.vision_problem ? (
        <p className="text-sm text-warn">{details.vision_problem} Con texto funciona igual.</p>
      ) : (
        <p className="text-sm text-soft">{details.vision ? "Ve imágenes." : `Solo texto: no ve imágenes${place.id === "device" ? " en el iPhone ni en el iPad" : ""}.`}</p>
      )}
      <div className="flex flex-wrap gap-2">
        {!details.problem && shown.length < usable.length && (
          <Button variant="ghost" onClick={() => setAll(true)}>Ver las {usable.length} versiones</Button>
        )}
        <Button variant="ghost" icon={<ExternalLink size={16} />} onClick={() => attempt(() => api.openExternal(link))}>
          Ver en Hugging Face
        </Button>
      </div>
    </div>
  );
}
