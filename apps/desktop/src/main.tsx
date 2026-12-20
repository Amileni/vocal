import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import "./styles.css";
import { applyTheme } from "./theme/apply";
import { DEFAULT_THEME } from "./theme/model";

// Colors are set before the first render; the saved theme follows once settings are read.
applyTheme(DEFAULT_THEME);

const root = document.getElementById("root");
if (root) {
  createRoot(root).render(
    <StrictMode>
      <App />
    </StrictMode>,
  );
}
