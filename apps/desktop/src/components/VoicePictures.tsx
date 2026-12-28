import type { Member } from "../api";
import { personOf } from "../people";
import { isSpeaking, membersOf, ownVoiceChannel, type ViewState } from "../state";
import { Avatar } from "./Avatar";

type Props = {
  state: ViewState;
  /** Right-click on another member. */
  onMemberMenu: (member: Member, x: number, y: number) => void;
};

/** Large pictures of the people in the user's own voice channel; nothing outside voice. */
export function VoicePictures({ state, onMemberMenu }: Props) {
  const channel = ownVoiceChannel(state);
  if (!channel) {
    return null;
  }
  return (
    <ul className="voice-pictures" aria-label={`In voice in ${channel.name}`}>
      {membersOf(state, channel.id).map((m) => {
        const speaking = isSpeaking(state, m.sessionId);
        return (
          <li
            key={m.sessionId}
            onContextMenu={(e) => {
              e.preventDefault();
              if (m.sessionId !== state.sessionId) {
                onMemberMenu(m, e.clientX, e.clientY);
              }
            }}
          >
            <Avatar person={personOf(state.people, m.userId, m.displayName)} size="large" speaking={speaking} />
            <span>
              {m.displayName}
              {speaking && <span className="visually-hidden"> (speaking)</span>}
            </span>
          </li>
        );
      })}
    </ul>
  );
}
