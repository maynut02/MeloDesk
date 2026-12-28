import { StrictMode } from "react";
import { RenderBoundary } from "@/components/RenderBoundary";
import { createRoot } from "react-dom/client";
import "pretendard/dist/web/variable/pretendardvariable-dynamic-subset.css";
import "../globals.css";
import "@/lib/bridge";
import { MiniQueueApp } from "./MiniQueueApp";

const syncDocumentHidden = () => {
  document.documentElement.toggleAttribute("data-doc-hidden", document.hidden);
};
syncDocumentHidden();
document.addEventListener("visibilitychange", syncDocumentHidden);

/** 미니 플레이어에 귀속된 투명 플로팅 재생목록 창(mini-queue.html). */
createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <RenderBoundary scope="compact">
      <MiniQueueApp />
    </RenderBoundary>
  </StrictMode>,
);
