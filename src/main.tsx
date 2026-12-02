import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import "pretendard/dist/web/variable/pretendardvariable.css";
import "./globals.css";
import { App } from "./App";

const syncDocumentHidden = () => {
  document.documentElement.toggleAttribute("data-doc-hidden", document.hidden);
};
syncDocumentHidden();
document.addEventListener("visibilitychange", syncDocumentHidden);

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
