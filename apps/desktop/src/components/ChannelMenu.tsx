import type { Channel } from "../api";
import { ContextMenu, MenuItem } from "./ContextMenu";

type Props = {
  channel: Channel;
  x: number;
  y: number;
  /** The user is in this voice channel. */
  here: boolean;
  unread: boolean;
  onOpen: () => void;
  onJoin: () => void;
  onLeave: () => void;
  onMarkRead: () => void;
  onClose: () => void;
};

/** Right-click on a channel. */
export function ChannelMenu(props: Props) {
  const pick = (action: () => void) => () => {
    props.onClose();
    action();
  };
  return (
    <ContextMenu x={props.x} y={props.y} label={props.channel.name} onClose={props.onClose}>
      {props.here ? (
        <MenuItem onClick={pick(props.onLeave)}>Leave voice</MenuItem>
      ) : (
        <MenuItem onClick={pick(props.onJoin)}>Join voice</MenuItem>
      )}
      <MenuItem onClick={pick(props.onOpen)}>Open chat</MenuItem>
      {props.unread && <MenuItem onClick={pick(props.onMarkRead)}>Mark as read</MenuItem>}
    </ContextMenu>
  );
}
