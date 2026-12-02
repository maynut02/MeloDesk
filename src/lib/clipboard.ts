/**
 * 글을 클립보드에 넣고, 넣었는지를 돌려준다. 누른 그 자리에서 불러야 한다(브라우저가 사용자 동작 안에서만 허락한다).
 * 보안 연결(https, localhost)이 아니거나 권한이 없으면 넣지 못한다.
 */
export async function copyText(text: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch (error) {
    console.warn("클립보드에 복사하지 못했습니다.", error);
    return false;
  }
}
