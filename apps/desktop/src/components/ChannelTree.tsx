import { buildTree, isSpeaking, type TreeNode, type ViewState } from "../state";

type Props = { state: ViewState; onJoin: (channelId: number) => void };

const PROFILE_LABELS: Record<string, string> = {
  voice: "Voice",
  lowLatency: "Low latency",
  eco: "Eco",
  music: "Music",
  lossy: "Lossy",
};

export function ChannelTree({ state, onJoin }: Props) {
  const tree = buildTree(state.channels, state.members.values());
  return (
    <ul className="tree" role="tree">
      {tree.map((node) => (
        <ChannelNode key={node.channel.id} node={node} state={state} onJoin={onJoin} />
      ))}
    </ul>
  );
}

function ChannelNode({ node, state, onJoin }: { node: TreeNode } & Props) {
  const here = state.sessionId !== null && state.members.get(state.sessionId)?.channelId === node.channel.id;
  return (
    <li role="treeitem" aria-expanded>
      <button
        className={here ? "channel current" : "channel"}
        title="Double-click to join"
        onDoubleClick={() => onJoin(node.channel.id)}
      >
        {node.channel.name}
        <span className="profile">{PROFILE_LABELS[node.channel.profile] ?? node.channel.profile}</span>
      </button>
      {node.members.length > 0 && (
        <ul className="members">
          {node.members.map((m) => (
            <li key={m.sessionId} className={isSpeaking(state, m.sessionId) ? "member speaking" : "member"}>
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
            <ChannelNode key={child.channel.id} node={child} state={state} onJoin={onJoin} />
          ))}
        </ul>
      )}
    </li>
  );
}
