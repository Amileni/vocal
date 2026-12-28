import type { ReactNode } from "react";
import type { Member, Profile } from "../api";
import { Avatar } from "./Avatar";
import { Icon, type IconName } from "./Icon";

type Props = {
  me: Member | undefined;
  person: Profile;
  /** Name of the voice channel the user is in. */
  channel: string | null;
  speaking: boolean;
  reconnecting: boolean;
  canInvite: boolean;
  /** Set when the channels are folded behind a button. */
  channels?: { shown: boolean; onToggle: () => void };
  onProfile: () => void;
  onVoiceState: (muted: boolean, deafened: boolean) => void;
  onLeave: () => void;
  onInvite: () => void;
  onSettings: () => void;
};

function Tool(props: { icon: IconName; off?: boolean; pressed?: boolean; disabled?: boolean; onClick: () => void; children: ReactNode }) {
  return (
    <button className="tool" aria-pressed={props.pressed} disabled={props.disabled} onClick={props.onClick}>
      <Icon name={props.icon} size={20} off={props.off} />
      <span>{props.children}</span>
    </button>
  );
}

/** On the glass: who the user is, and what they do most. */
export function Header(props: Props) {
  const { me, person, channel, channels } = props;
  return (
    <header>
      <button className="own-picture" disabled={!me} aria-label="My profile" title="My profile" onClick={props.onProfile}>
        <Avatar person={person} size="medium" speaking={props.speaking} />
      </button>
      <div className="own">
        <div className="own-line">
          <span className="who">{person.displayName || "…"}</span>
          {channel !== null && <span className="own-channel">in {channel}</span>}
          {props.reconnecting && <span className="status">Reconnecting…</span>}
        </div>
        {person.personalMessage && (
          <div className="own-message" title={person.personalMessage}>
            {person.personalMessage}
          </div>
        )}
      </div>
      <div className="tools">
        {channels && (
          <Tool icon="speaker" pressed={channels.shown} onClick={channels.onToggle}>
            Channels
          </Tool>
        )}
        <Tool
          icon="microphone"
          off={me?.muted}
          pressed={me?.muted ?? false}
          disabled={!me}
          onClick={() => me && props.onVoiceState(!me.muted, me.deafened)}
        >
          {me?.muted ? "Unmute" : "Mute"}
        </Tool>
        <Tool
          icon="headphones"
          off={me?.deafened}
          pressed={me?.deafened ?? false}
          disabled={!me}
          onClick={() => me && props.onVoiceState(me.muted, !me.deafened)}
        >
          {me?.deafened ? "Undeafen" : "Deafen"}
        </Tool>
        {channel !== null && (
          <Tool icon="leave" onClick={props.onLeave}>
            Leave
          </Tool>
        )}
        <span className="tools-rule" />
        {props.canInvite && (
          <Tool icon="add" onClick={props.onInvite}>
            Invite
          </Tool>
        )}
        <Tool icon="settings" onClick={props.onSettings}>
          Settings
        </Tool>
      </div>
    </header>
  );
}
