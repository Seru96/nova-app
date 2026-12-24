import "@fontsource-variable/commissioner";
import "@fontsource/marcellus";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import { startTheme } from "./lib/theme";
import { fitAboveKeyboard } from "./lib/viewport";
import "./styles.css";

startTheme();
const root = document.getElementById("root")!;
fitAboveKeyboard(root);
createRoot(root).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
