import { StrictMode } from "react";
import { RenderBoundary } from "@/components/RenderBoundary";
import { createRoot } from "react-dom/client";
import "pretendard/dist/web/variable/pretendardvariable-dynamic-subset.css";
import "../globals.css";
import { TrayMenu } from "./TrayMenu";

/** 알림 영역 아이콘의 메뉴 창(tray.html). 앱 화면(src/main.tsx)의 글꼴·색을 그대로 쓰고 메뉴 하나만 그린다. */
createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <RenderBoundary scope="compact">
      <TrayMenu />
    </RenderBoundary>
  </StrictMode>,
);
