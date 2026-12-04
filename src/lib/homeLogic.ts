import type { HomeChip, MusicCard, MusicShelf } from "./music";

export const MAX_HOME_PAGES = 4;

function cardIdentity(card: MusicCard): string {
  if (card.kind === "song") return `song:${card.track.videoId}`;
  if (card.kind === "browse") return `browse:${card.id}:${card.params}`;
  return `${card.kind}:${card.id}`;
}

function shelfIdentity(shelf: MusicShelf): string {
  const first = shelf.cards[0] ? cardIdentity(shelf.cards[0]) : "";
  const last = shelf.cards.length > 1 ? cardIdentity(shelf.cards[shelf.cards.length - 1]) : "";
  return `${shelf.title}\0${shelf.cards.length}\0${first}\0${last}`;
}

/** 홈 이어 불러오기에서 빈 선반과 이미 표시된 선반을 빼고 새 선반만 순서대로 돌려준다. */
export function uniqueNewShelves(existing: readonly MusicShelf[], incoming: readonly MusicShelf[]): MusicShelf[] {
  const seen = new Set<string>();
  for (const shelf of existing) seen.add(shelfIdentity(shelf));
  const added: MusicShelf[] = [];
  for (const shelf of incoming) {
    if (shelf.cards.length === 0) continue;
    const key = shelfIdentity(shelf);
    if (seen.has(key)) continue;
    seen.add(key);
    added.push(shelf);
  }
  return added;
}

/** 홈 필터 칩이 현재 활성 표시되어야 하는지 계산한다(로딩 중 이전 선택 칩의 잔상을 남기지 않는다). */
export function isHomeChipActive(
  chip: HomeChip,
  chips: readonly HomeChip[],
  chipParams: string,
  state: "loading" | "ready" | "failed",
): boolean {
  if (chipParams === "") return false;
  const hasExactChipMatch = chips.some((candidate) => candidate.params === chipParams);
  return hasExactChipMatch ? chip.params === chipParams : state === "ready" && chip.selected;
}

/** 다음 홈 이어 불러오기 토큰을 검증한다. 페이지 상한에 도달했거나 자기 루프(같은 토큰 반복)면 종료한다. */
export function nextHomeContinuation(
  current: string,
  incoming: string | null | undefined,
  nextPageCount: number,
  maxPages = MAX_HOME_PAGES,
): string | null {
  return nextPageCount < maxPages && typeof incoming === "string" && incoming.length > 0 && incoming !== current
    ? incoming
    : null;
}
