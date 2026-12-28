// A picture of a message, served by the `vocal-media` protocol (decision D11). Animated GIFs
// play only while visible, and up to 8 MiB without a click (decision D15); the first-frame
// thumbnail shows until then.
import { useEffect, useRef, useState } from "react";
import type { Attachment } from "../api";
import { useEscape } from "../components/Dialog";
import { AUTOPLAY_GIF_BYTES, mediaUrl, pictureUrl, retryPicture, type PictureLoad } from "./model";

const WINDOWS = typeof navigator !== "undefined" && navigator.userAgent.includes("Windows");

/** "always", or "onHover" (also the default when the system asks for reduced motion). */
export type GifMode = "always" | "onHover";

type Props = {
  messageId: number;
  attachment: Attachment;
  /** The connection; a new one asks again for a picture that failed. */
  sessionId: number | null;
  gifMode: GifMode;
  onOpen: () => void;
};

function useVisible(ref: React.RefObject<HTMLElement | null>) {
  const [visible, setVisible] = useState(false);
  useEffect(() => {
    const element = ref.current;
    if (!element || typeof IntersectionObserver === "undefined") {
      setVisible(true);
      return;
    }
    const observer = new IntersectionObserver((entries) => {
      setVisible(entries.some((e) => e.isIntersecting));
    });
    observer.observe(element);
    return () => observer.disconnect();
  }, [ref]);
  return visible;
}

export function Picture({ messageId, attachment, sessionId, gifMode, onOpen }: Props) {
  const ref = useRef<HTMLButtonElement>(null);
  const visible = useVisible(ref);
  const [hover, setHover] = useState(false);
  const [clicked, setClicked] = useState(false);
  const [last, setLast] = useState<PictureLoad>({ session: sessionId, failed: false, again: false });
  const load = retryPicture(last, sessionId);
  const thumb = mediaUrl(messageId, attachment.index, "thumb", WINDOWS);
  const file = mediaUrl(messageId, attachment.index, "file", WINDOWS);

  let src: string;
  if (attachment.animated) {
    const allowed = attachment.size <= AUTOPLAY_GIF_BYTES || clicked;
    const wanted = gifMode === "always" || hover || clicked;
    src = allowed && wanted && visible && !load.failed ? file : thumb;
  } else {
    src = attachment.thumbnail ? thumb : file;
  }
  const width = attachment.thumbnail ? attachment.thumbnailWidth : attachment.width;
  const height = attachment.thumbnail ? attachment.thumbnailHeight : attachment.height;

  return (
    <button
      ref={ref}
      className="chat-picture"
      title={attachment.name}
      onMouseEnter={() => setHover(true)}
      onMouseLeave={() => setHover(false)}
      onClick={() => {
        if (attachment.animated && !clicked) {
          setClicked(true);
        } else {
          onOpen();
        }
      }}
    >
      <img
        src={pictureUrl(src, load)}
        alt={attachment.name}
        width={width || undefined}
        height={height || undefined}
        loading="lazy"
        // Kept, so that the next connection does not ask for it again.
        onLoad={() => setLast(load)}
        onError={() => setLast({ ...load, failed: true })}
      />
      {attachment.animated && src === thumb && <span className="chat-gif-label">GIF</span>}
    </button>
  );
}

/** The full picture over the window. */
export function PictureViewer({
  messageId,
  attachment,
  onClose,
}: {
  messageId: number;
  attachment: Attachment;
  onClose: () => void;
}) {
  useEscape(onClose);
  return (
    <div className="overlay" role="dialog" aria-label={attachment.name} onClick={onClose}>
      <img
        className="chat-viewer"
        src={mediaUrl(messageId, attachment.index, "file", WINDOWS)}
        alt={attachment.name}
      />
    </div>
  );
}
