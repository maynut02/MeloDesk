/*
 * 아이콘 출처: IconMCP (https://iconmcp.com), MCP get_icon으로 받은 그림을 고정해 둔 것
 * (2026-11-09, more-horizontal·info·close·lyrics·chevron-right·chevron-left·chevron-down은 2026-11-10).
 * more-horizontal만 점을 굵게 하려고 stroke 3으로 받았다.
 * 16단위 격자, 모서리 반경 2(기본값). 선 굵기는 IconMCP의 stroke 값으로
 * outline은 1.75(=1.167단위), solid인 재생·일시정지는 기본값 1.25(=0.833단위)로 받았다.
 * stroke는 24px 기준 굵기다. solid는 viewBox 단위 그대로라 아이콘 크기에 비례해 굵어지고(모서리를 둥글리는 선이라 모양의 일부다),
 * outline은 어느 크기에서나 1.75px로 그린다(globals.css의 svg[data-outline]).
 *
 * 그 외 직접 그린 아이콘(이전·다음 곡, 반복, 재생목록, 플레이리스트, 섞기, 더하기, 체크, 연필, 휴지통, 돋보기, 링크, 메뉴, 집, 나침반,
 * 사람, 하트, 싫어요, 책갈피, 음반, 믹스, 압정, 스톱워치, 오디오 파형, 크로스페이드, 새로고침, 슬라이더, 음량 평준화, 재생 원형, 다운로드,
 * 외부 링크, 키보드, 종, AirPlay·기기 9종, PC, 앱 창, 전원, 창 제어, 미니 플레이어)은
 * IconMCP에서 받은 것이 아니다. 같은 격자·선 굵기·끝 모양에 맞춰 이 저장소에서 그렸다.
 *
 * 미니 플레이어·트레이 창과 공유하는 핵심 아이콘(iconsCore)과 메인 앱 전용 아이콘(iconsApp)을 분리해
 * 멀티 엔트리 빌드에서 미사용 SVG가 트레이·미니 번들에 섞이지 않게 한다.
 *
 * MIT License
 *
 * Copyright (c) 2026 UI8
 *
 * Permission is hereby granted, free of charge, to any person obtaining a copy
 * of this software and associated documentation files (the "Software"), to deal
 * in the Software without restriction, including without limitation the rights
 * to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
 * copies of the Software, and to permit persons to whom the Software is
 * furnished to do so, subject to the following conditions:
 *
 * The above copyright notice and this permission notice shall be included in all
 * copies or substantial portions of the Software.
 *
 * THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
 * IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
 * FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
 * AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
 * LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
 * OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
 * SOFTWARE.
 */
export * from "./iconsCore";
export * from "./iconsApp";
