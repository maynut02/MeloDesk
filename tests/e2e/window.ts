export const report = (body: string) => fetch("/__playback_result", { method: "POST", body });
export const delay = (ms: number) => {
  const { promise, resolve } = Promise.withResolvers<void>();
  window.setTimeout(resolve, ms);
  return promise;
};

export async function until<T>(step: string, check: () => T | Promise<T>): Promise<NonNullable<T>> {
  const deadline = performance.now() + 12_000;
  do {
    const result = await check();
    if (result) return result;
    await delay(60);
  } while (performance.now() < deadline);
  throw new Error(`${step} (${location.pathname})`);
}

export const visible = <T extends HTMLElement>(selector: string) =>
  [...document.querySelectorAll<T>(selector)].find((el) => !el.closest("[inert]") && el.getClientRects().length);

export const control = (label: string) => until(label, () => visible<HTMLButtonElement>(`button[aria-label="${label}"]`));
