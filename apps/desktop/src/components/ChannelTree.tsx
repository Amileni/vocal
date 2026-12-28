import { profileLabel } from "../profiles";
import { personOf } from "../people";
import { buildTree, isSpeaking, type TreeNode, type ViewState } from "../state";

import type { Channel, Member } from "../api";
import { Avatar } from "./Avatar";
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
  const inVoice = [...state.members.values()].some((m) => m.channelId !== 0);
  return (
    <div
      className="channels"
      onContextMenu={(e) => {
        if (!e.defaultPrevented) {
          e.preventDefault();
          props.onTreeMenu(e.clientX, e.clientY);
        }
      }}
    >
      <h2>Channels</h2>
      <ul className="tree" role="tree" aria-label="Channels">
        {tree.map((node) => (
          <ChannelNode key={node.channel.id} node={node} {...props} />
        ))}
      </ul>
      {!inVoice && <p className="hint">Nobody is in voice. Double-click a channel to join it.</p>}
    </div>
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
        <span className="channel-name">{node.channel.name}</span>
        {node.channel.profile !== "voice" && (
          <span className="profile">{profileLabel(node.channel.profile)}</span>
        )}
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
          {node.members.map((m) => {
            const speaking = isSpeaking(state, m.sessionId);
            const person = personOf(state.people, m.userId, m.displayName);
            return (
            <li
              key={m.sessionId}
              className="member"
              onContextMenu={(e) => {
                e.preventDefault();
                if (m.sessionId !== state.sessionId) {
                  onMemberMenu(m, e.clientX, e.clientY);
                }
              }}
            >
              <Avatar person={person} size="small" speaking={speaking} />
              <span className="member-lines">
                <span className="member-name">
                  {m.displayName}
                  {m.sessionId === state.sessionId && <span className="you"> (you)</span>}
                  {speaking && <span className="visually-hidden"> (speaking)</span>}
                </span>
                {person.personalMessage && (
                  <span className="member-message" title={person.personalMessage}>
                    {person.personalMessage}
                  </span>
                )}
              </span>
              {m.muted && (
                <span className="flag" role="img" aria-label="muted" title="Muted">
                  <Icon name="microphone" off />
                </span>
              )}
              {m.deafened && (
                <span className="flag" role="img" aria-label="deafened" title="Deafened">
                  <Icon name="headphones" off />
                </span>
              )}
            </li>
            );
          })}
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
