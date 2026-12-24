/**
 * En iOS el teclado no encoge la página: la desplaza entera y el chat se sale
 * de la pantalla. Esto ajusta Nova a la parte que queda a la vista.
 */
export function fitAboveKeyboard(root: HTMLElement) {
  const visible = window.visualViewport;
  if (!visible || !window.matchMedia("(pointer: coarse)").matches) return;
  const page = document.documentElement;
  const fit = () => {
    // `innerHeight` no sirve: en iOS también encoge con el teclado.
    const open = Math.abs(visible.scale - 1) < 0.01 && page.clientHeight - visible.height > 100;
    page.toggleAttribute("data-keyboard", open);
    root.style.height = open ? `${visible.height}px` : "";
    // También sirve de referencia para lo que va fijo, como el menú o los avisos.
    root.style.transform = open ? `translateY(${visible.offsetTop}px)` : "";
  };
  visible.addEventListener("resize", fit);
  visible.addEventListener("scroll", fit);
}
