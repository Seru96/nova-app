import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import { fitAboveKeyboard } from "./lib/viewport";
import "./styles.css";

const root = document.getElementById("root")!;
fitAboveKeyboard(root);
createRoot(root).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
