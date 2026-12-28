import { useState } from "react";
import type { Profile } from "../api";
import { avatarUrl, initials, personClass } from "../people";

const WINDOWS = typeof navigator !== "undefined" && navigator.userAgent.includes("Windows");

type Props = {
  person: Profile;
  /** `small` in lists and messages, `medium` in the header and menus, `large` in the column,
   * `huge` in the profile. */
  size: "tiny" | "small" | "medium" | "large" | "huge";
  speaking?: boolean;
};

/** Someone's picture, or their initials on their color. The name is always written beside it. */
export function Avatar({ person, size, speaking = false }: Props) {
  /** The picture that could not be shown: another one is tried again. */
  const [failed, setFailed] = useState("");
  const classes = ["avatar", size, personClass(person.userId), speaking && "speaking"];
  return (
    <span className={classes.filter(Boolean).join(" ")} aria-hidden>
      {person.avatar && failed !== person.avatar ? (
        <img
          src={avatarUrl(person.avatar, WINDOWS)}
          alt=""
          draggable={false}
          onError={() => setFailed(person.avatar)}
        />
      ) : (
        <span className="avatar-initials">{initials(person.displayName)}</span>
      )}
    </span>
  );
}
