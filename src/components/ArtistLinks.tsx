import { Link } from "@/router";
import { Fragment, memo } from "react";
import { musicHref, searchHref } from "@/lib/routes";
import { MarqueeText } from "./MarqueeText";
import pillLink from "./PillLink.module.css";

type LinksProps = {
  /** 사람 이름 하나씩(아티스트, 참여자, 크레딧) */
  names: readonly string[];
  /** 아티스트 화면이 있는 이름과 그 화면의 ID(곡 정보의 artistIds). 여기에 있는 이름은 그 화면으로, 없는 이름은 검색으로 잇는다. */
  ids?: Readonly<Record<string, string>>;
};

/**
 * 이름들을 쉼표로 잇되, 이름마다 그 아티스트의 화면(`ids`에 있을 때)이나 그 이름의 검색 결과로 가는 링크로 만든다.
 * skipTab은 흐르는 줄 뒤에 붙는 둘째 벌에 쓴다. 눌리기는 하되 Tab은 서지 않아, 같은 링크에 두 번 서지 않는다.
 */
export const ArtistLinks = memo(function ArtistLinks({
  names,
  ids,
  skipTab = false,
}: LinksProps & { skipTab?: boolean }) {
  if (names.length === 0) return null;
  return names.map((name, index) => (
    <Fragment key={name}>
      {index > 0 ? ", " : null}
      <Link
        // 이름이 "constructor" 같은 것이어도 `ids`에 적힌 것만 본다.
        href={ids && Object.hasOwn(ids, name) ? musicHref({ kind: "artist", id: ids[name] }) : searchHref(name)}
        className={pillLink.link}
        tabIndex={skipTab ? -1 : undefined}
      >
        {name}
      </Link>
    </Fragment>
  ));
});

/**
 * 곡의 아티스트 한 줄(재생 화면, 대화상자 머리줄). 자리보다 길면 줄바꿈하지 않고 옆으로 흐른다.
 * 줄바꿈하면 두 줄에 걸친 이름에 마우스를 올렸을 때 알약 배경이 엉뚱한 자리에 뜬다.
 */
export const ArtistLine = memo(function ArtistLine({
  names,
  ids,
  fallback = "",
  reveal,
}: LinksProps & { /** 이름이 없을 때 대신 보일 글자 */ fallback?: string; reveal?: "self" }) {
  if (names.length === 0) return <MarqueeText text={fallback} reveal={reveal} />;
  return (
    <MarqueeText text={names.join(", ")} reveal={reveal} copy={<ArtistLinks names={names} ids={ids} skipTab />}>
      <ArtistLinks names={names} ids={ids} />
    </MarqueeText>
  );
});
