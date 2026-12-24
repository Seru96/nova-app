import { useEffect, useRef, useState } from "react";
import type { PDFDocumentProxy, PDFPageProxy } from "pdfjs-dist";
import { api } from "../lib/api";

async function openPdf(id: string) {
  Object.assign(globalThis, { pdfjsWorker: await import("pdfjs-dist/legacy/build/pdf.worker.mjs") });
  const pdf = await import("pdfjs-dist/legacy/build/pdf.mjs");
  const options = { data: new Uint8Array(await api.readDocument(id)), isEvalSupported: false, isOffscreenCanvasSupported: false };
  return { task: pdf.getDocument(options), TextLayer: pdf.TextLayer };
}

type Reader = Awaited<ReturnType<typeof openPdf>>;
type Book = { doc: PDFDocumentProxy; TextLayer: Reader["TextLayer"]; ratio: number };

function Page({ book, index, failed }: { book: Book; index: number; failed: () => void }) {
  const box = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(0);
  const [visible, setVisible] = useState(false);
  useEffect(() => {
    const node = box.current!;
    const observer = new IntersectionObserver(([entry]) => setVisible(!!entry?.isIntersecting), {
      root: node.parentElement, rootMargin: "400px 0px",
    });
    const resize = new ResizeObserver(() => setWidth(node.clientWidth));
    observer.observe(node);
    resize.observe(node);
    return () => { observer.disconnect(); resize.disconnect(); };
  }, []);

  useEffect(() => {
    if (!visible || !width) return;
    const node = box.current!;
    let stopped = false;
    let page: PDFPageProxy | undefined;
    let task: ReturnType<PDFPageProxy["render"]> | undefined;
    let layer: InstanceType<Reader["TextLayer"]> | undefined;
    const canvas = document.createElement("canvas");
    const draw = async () => {
      page = await book.doc.getPage(index);
      if (stopped) return;
      const scale = width / page.getViewport({ scale: 1 }).width;
      const viewport = page.getViewport({ scale });
      const density = Math.min(devicePixelRatio, Math.sqrt(6000000 / (width * viewport.height)));
      node.style.aspectRatio = `${width} / ${viewport.height}`;
      node.style.setProperty("--total-scale-factor", String(scale * page.userUnit));
      canvas.width = Math.ceil(width * density);
      canvas.height = Math.ceil(viewport.height * density);
      canvas.className = "block h-full w-full";
      const text = document.createElement("div");
      text.className = "pdf-text absolute inset-0 overflow-hidden text-left leading-none";
      node.append(canvas, text);
      task = page.render({ canvas, viewport, transform: [density, 0, 0, density, 0, 0] });
      layer = new book.TextLayer({ textContentSource: page.streamTextContent(), container: text, viewport });
      const [, , annotations] = await Promise.all([task.promise, layer.render(), page.getAnnotations()]);
      if (stopped) return;
      for (const { url, rect } of annotations) {
        if (!url || !rect || !/^(https?:|mailto:)/i.test(url)) continue;
        const [x, y] = viewport.convertToViewportPoint(rect[0], rect[1]);
        const [endX, endY] = viewport.convertToViewportPoint(rect[2], rect[3]);
        const link = document.createElement("a");
        link.href = url;
        link.title = url;
        link.className = "absolute";
        Object.assign(link.style, {
          left: Math.min(x, endX) + "px", top: Math.min(y, endY) + "px",
          width: Math.abs(x - endX) + "px", height: Math.abs(y - endY) + "px",
        });
        link.onclick = (event) => { event.preventDefault(); void api.openExternal(url); };
        node.append(link);
      }
    };
    void draw().catch(() => { if (!stopped) failed(); });
    return () => {
      stopped = true;
      task?.cancel();
      layer?.cancel();
      node.replaceChildren();
      canvas.width = canvas.height = 0;
      page?.cleanup();
    };
  }, [book, index, visible, width, failed]);
  return <div ref={box} aria-label={`Página ${index}`} className="relative mb-3 w-full bg-white shadow-sm" style={{ aspectRatio: book.ratio }} />;
}

export default function PdfView({ id, failed }: { id: string; failed: () => void }) {
  const [book, setBook] = useState<Book>();
  useEffect(() => {
    let current = true;
    const reader = openPdf(id);
    void reader.then(async ({ task, TextLayer }) => {
      const doc = await task.promise;
      const first = (await doc.getPage(1)).getViewport({ scale: 1 });
      if (current) setBook({ doc, TextLayer, ratio: first.width / first.height });
    }).catch(() => current && failed());
    return () => {
      current = false;
      void reader.then(({ task }) => task.destroy()).catch(() => {});
    };
  }, [id, failed]);
  return (
    <div className="h-full overflow-auto bg-page p-2">
      {book ? Array.from({ length: book.doc.numPages }, (_, i) =>
        <Page key={i} index={i + 1} book={book} failed={failed} />) : "Abriendo el PDF…"}
    </div>
  );
}
