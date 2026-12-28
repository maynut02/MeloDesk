import { StrictMode } from "react";
import { RenderBoundary } from "@/components/RenderBoundary";
import { createRoot } from "react-dom/client";
import "pretendard/dist/web/variable/pretendardvariable-dynamic-subset.css";
import { watchWebviewIdle } from "@/lib/webviewIdle";
import { preparePlayback } from "@/lib/backgroundPlayback";
import "./globals.css";
import { App } from "./App";

const syncDocumentHidden = () => {
  document.documentElement.toggleAttribute("data-doc-hidden", document.hidden);
};
syncDocumentHidden();
watchWebviewIdle();
document.addEventListener("visibilitychange", syncDocumentHidden);

function mount() {
  createRoot(document.getElementById("root")!).render(
    <StrictMode>
      <RenderBoundary>
        <App />
      </RenderBoundary>
    </StrictMode>,
  );
}

if (window.__MELODESK_RESTORE__) void preparePlayback().then(mount);
else mount();
