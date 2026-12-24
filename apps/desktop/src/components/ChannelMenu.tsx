import type { Channel } from "../api";
import type { ChannelTask } from "./ChannelDialog";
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
  /** Set for users who may manage channels. */
  onManage?: (task: ChannelTask) => void;
  onClose: () => void;
};

/** Right-click on a channel. */
export function ChannelMenu(props: Props) {
  const { channel, onManage } = props;
  const pick = (action: () => void) => () => {
    props.onClose();
    action();
  };
  return (
    <ContextMenu x={props.x} y={props.y} label={channel.name} onClose={props.onClose}>
      {props.here ? (
        <MenuItem onClick={pick(props.onLeave)}>Leave voice</MenuItem>
      ) : (
        <MenuItem onClick={pick(props.onJoin)}>Join voice</MenuItem>
      )}
      <MenuItem onClick={pick(props.onOpen)}>Open chat</MenuItem>
      {props.unread && <MenuItem onClick={pick(props.onMarkRead)}>Mark as read</MenuItem>}
      {onManage && (
        <>
          <hr />
          <MenuItem onClick={pick(() => onManage({ kind: "edit", channel }))}>Edit channel</MenuItem>
          <MenuItem onClick={pick(() => onManage({ kind: "create", parent: channel }))}>
            New sub-channel
          </MenuItem>
          <MenuItem onClick={pick(() => onManage({ kind: "create", parent: null }))}>New channel</MenuItem>
          <MenuItem danger onClick={pick(() => onManage({ kind: "delete", channel }))}>
            Delete channel
          </MenuItem>
        </>
      )}
    </ContextMenu>
  );
}
