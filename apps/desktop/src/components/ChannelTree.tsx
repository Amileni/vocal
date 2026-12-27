import { profileLabel } from "../profiles";
import { buildTree, isSpeaking, type TreeNode, type ViewState } from "../state";

import type { Channel, Member } from "../api";
import { Icon } from "./Icon";

type Props = {
  state: ViewState;
  unread: Map<number, { count: number; mentions: number }>;
  /** The channel whose chat shows. */
  openChannel: number | null;
  /** Click: shows the channel's chat without joining voice. */
  onOpen: (channelId: number) => void;
  onJoin: (channelId: number) => void;
  /** Right-click on another member. */
  onMemberMenu: (member: Member, x: number, y: number) => void;
  /** Right-click on a channel. */
  onChannelMenu: (channel: Channel, x: number, y: number) => void;
  /** Right-click beside the channels. */
  onTreeMenu: (x: number, y: number) => void;
};

export function ChannelTree(props: Props) {
  const { state } = props;
  const tree = buildTree(state.channels, state.members.values());
  return (
    <ul
      className="tree"
      role="tree"
      onContextMenu={(e) => {
        if (!e.defaultPrevented) {
          e.preventDefault();
          props.onTreeMenu(e.clientX, e.clientY);
        }
      }}
    >
      {tree.map((node) => (
        <ChannelNode key={node.channel.id} node={node} {...props} />
      ))}
    </ul>
  );
}

function ChannelNode(props: { node: TreeNode } & Props) {
  const { node, state, onChannelMenu, onJoin, onMemberMenu, onOpen } = props;
  const here = state.sessionId !== null && state.members.get(state.sessionId)?.channelId === node.channel.id;
  const unread = props.unread.get(node.channel.id);
  const classes = ["channel", here && "current", props.openChannel === node.channel.id && "open"]
    .filter(Boolean)
    .join(" ");
  return (
    <li role="treeitem" aria-expanded aria-selected={props.openChannel === node.channel.id}>
      <button
        className={classes}
        title="Click to open the chat, double-click to join"
        onClick={() => onOpen(node.channel.id)}
        onDoubleClick={() => onJoin(node.channel.id)}
        onContextMenu={(e) => {
          e.preventDefault();
          onChannelMenu(node.channel, e.clientX, e.clientY);
        }}
      >
        <Icon name={node.channel.profile === "music" ? "music" : "speaker"} />
        {node.channel.name}
        <span className="profile">{profileLabel(node.channel.profile)}</span>
        {unread && unread.mentions > 0 && (
          <span className="unread mentions" aria-label={`${unread.mentions} mentions`}>
            @{unread.mentions}
          </span>
        )}
        {unread && unread.count > 0 && (
          <span className="unread" aria-label={`${unread.count} unread`}>
            {unread.count}
          </span>
        )}
      </button>
      {node.members.length > 0 && (
        <ul className="members">
          {node.members.map((m) => (
            <li
              key={m.sessionId}
              className={isSpeaking(state, m.sessionId) ? "member speaking" : "member"}
              onContextMenu={(e) => {
                e.preventDefault();
                if (m.sessionId !== state.sessionId) {
                  onMemberMenu(m, e.clientX, e.clientY);
                }
              }}
            >
              <span className="dot" aria-label={isSpeaking(state, m.sessionId) ? "speaking" : undefined} />
              {m.displayName}
              {m.sessionId === state.sessionId && <span className="you"> (you)</span>}
              {m.muted && <span className="flag"> muted</span>}
              {m.deafened && <span className="flag"> deafened</span>}
            </li>
          ))}
        </ul>
      )}
      {node.children.length > 0 && (
        <ul className="tree">
          {node.children.map((child) => (
            <ChannelNode key={child.channel.id} {...props} node={child} />
          ))}
        </ul>
      )}
    </li>
  );
}
