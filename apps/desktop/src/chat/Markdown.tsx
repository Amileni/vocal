// Message text as Markdown (decision D10): no raw HTML, no images; links open only through
// `onLink`, which asks the user first.
import Markdown, { type Components } from "react-markdown";

type Props = {
  text: string;
  onLink: (href: string) => void;
};

/** Elements a message may never produce, even from Markdown syntax. */
export const DISALLOWED = ["img", "script", "iframe", "object", "embed", "style", "form", "input"];

export function MessageText({ text, onLink }: Props) {
  const components: Components = {
    a: ({ href, children }) => (
      <a
        className="chat-link"
        href={href}
        onClick={(e) => {
          e.preventDefault();
          if (href) {
            onLink(href);
          }
        }}
      >
        {children}
      </a>
    ),
  };
  return (
    <div className="chat-text">
      <Markdown skipHtml disallowedElements={DISALLOWED} unwrapDisallowed components={components}>
        {text}
      </Markdown>
    </div>
  );
}

/** The same text in a few lines, for a quote: its words, neither links nor blocks. */
export function QuoteText({ text }: { text: string }) {
  return (
    <Markdown skipHtml allowedElements={["strong", "em", "code"]} unwrapDisallowed>
      {text}
    </Markdown>
  );
}
