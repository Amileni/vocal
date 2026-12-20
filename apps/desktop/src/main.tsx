import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import "./styles.css";
import { applyTheme, cachedTheme } from "./theme/apply";

// Colors are set before the first render, from the last theme applied; the saved theme
// follows once settings are read.
applyTheme(cachedTheme());

const root = document.getElementById("root");
if (root) {
  createRoot(root).render(
    <StrictMode>
      <App />
    </StrictMode>,
  );
}
