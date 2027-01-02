import { blockHiddenHistory, guardWebView, trackFieldEdit } from "./desktopInput";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";

if (typeof window !== "undefined" && "__TAURI_INTERNALS__" in window) window.addEventListener("keydown", guardWebView, true);

for (const type of ["focus", "blur", "reset", "input"]) document.addEventListener(type, trackFieldEdit, true);
document.addEventListener("beforeinput", blockHiddenHistory, true);

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <App />
  </StrictMode>
);
