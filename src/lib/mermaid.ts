let last = 0;

/** Dibuja un diagrama Mermaid. La biblioteca pesa: solo se carga si hace falta. */
export async function drawMermaid(text: string): Promise<string> {
  const { default: mermaid } = await import("mermaid");
  mermaid.initialize({ startOnLoad: false, securityLevel: "strict", fontFamily: "system-ui, sans-serif" });
  const { svg } = await mermaid.render(`nova-diagrama-${++last}`, text);
  return svg;
}
