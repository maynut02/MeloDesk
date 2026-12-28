import { StrictMode } from "react";
import { RenderBoundary } from "@/components/RenderBoundary";
import { createRoot } from "react-dom/client";
import "pretendard/dist/web/variable/pretendardvariable-dynamic-subset.css";
import { watchWebviewIdle } from "@/lib/webviewIdle";
import "../globals.css";
import "@/lib/bridge";
import { MiniApp } from "./MiniApp";

const syncDocumentHidden = () => {
  document.documentElement.toggleAttribute("data-doc-hidden", document.hidden);
};
syncDocumentHidden();
watchWebviewIdle();
document.addEventListener("visibilitychange", syncDocumentHidden);

/** 항상-위 투명 알약 데스크톱 미니 플레이어 창(mini.html). */
createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <RenderBoundary scope="compact">
      <MiniApp />
    </RenderBoundary>
  </StrictMode>,
);
