import { useEffect, useRef, useState } from "react";
import { api, errorText, type Crop, type Drawing, type Profile, type ProfileChange } from "../api";
import { cropAfterKey, largestSide, moveCrop, resizeCrop, smallestSide, startCrop } from "../crop";
import { DRAWINGS } from "../drawings";
import { MAX_DISPLAY_NAME, MAX_PERSONAL_MESSAGE, characterCount } from "../people";
import { Avatar } from "./Avatar";
import { Dialog } from "./Dialog";

/** As the plan and the decoding limits of the Rust side have it. */
const MAX_FILE_BYTES = 20 * 1024 * 1024;
const FILE_TYPES = ["image/jpeg", "image/png", "image/webp", "image/gif"];

/** The picture the profile will have, once saved. */
type Choice =
  | { kind: "unchanged" }
  | { kind: "remove" }
  | { kind: "drawing"; name: Drawing }
  | { kind: "file"; file: File; image: ImageBitmap; crop: Crop };

type Props = { person: Profile; onSignOut: () => void; onClose: () => void };

/** The user's own name, picture and personal message. Nothing is sent before Save. */
export function ProfileDialog({ person, onSignOut, onClose }: Props) {
  const [name, setName] = useState(person.displayName);
  const [message, setMessage] = useState(person.personalMessage);
  const [choice, setChoice] = useState<Choice>({ kind: "unchanged" });
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const count = characterCount(message);
  const nameCount = characterCount(name);
  const nameChanged = name.trim() !== person.displayName;
  const messageChanged = message.trim() !== person.personalMessage;
  const changed = nameChanged || messageChanged || choice.kind !== "unchanged";

  // A decoded photo takes tens of megabytes: freed once replaced, or with the window.
  const image = choice.kind === "file" ? choice.image : null;
  useEffect(() => () => image?.close(), [image]);

  const pickFile = async (file: File) => {
    setError(null);
    if (!FILE_TYPES.includes(file.type)) {
      setError("Choose a JPEG, PNG, WebP or GIF picture.");
    } else if (file.size > MAX_FILE_BYTES) {
      setError("This picture is larger than 20 MiB.");
    } else {
      try {
        // Upright, as the Rust side crops it; the first frame of a GIF.
        const image = await createImageBitmap(file);
        setChoice({ kind: "file", file, image, crop: startCrop(image) });
      } catch {
        setError("This picture cannot be read.");
      }
    }
  };

  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      const change: ProfileChange = {};
      if (nameChanged) {
        change.displayName = name.trim();
      }
      if (messageChanged) {
        change.personalMessage = message.trim();
      }
      if (choice.kind === "remove") {
        change.avatar = { type: "remove" };
      } else if (choice.kind === "drawing") {
        change.avatar = { type: "drawing", name: choice.name };
      } else if (choice.kind === "file") {
        change.avatar = { type: "picture", avatar: await api.cropAvatar(choice.file, choice.crop) };
      }
      await api.setProfile(change);
      onClose();
    } catch (e) {
      setError(errorText(e));
      setBusy(false);
    }
  };

  const drawing = choice.kind === "drawing" ? DRAWINGS.find((d) => d.name === choice.name) : undefined;
  const hasPicture = choice.kind === "unchanged" ? person.avatar !== "" : choice.kind !== "remove";
  return (
    <Dialog
      title="My profile"
      className="profile-dialog"
      keepOnOutsideClick
      onClose={onClose}
      footer={
        <>
          <button onClick={onSignOut}>Sign out</button>
          <span className="spacer" />
          <button onClick={onClose}>Cancel</button>
          <button
            className="primary"
            disabled={busy || !changed || nameCount > MAX_DISPLAY_NAME || count > MAX_PERSONAL_MESSAGE}
            onClick={() => void save()}
          >
            {busy ? "Saving…" : "Save"}
          </button>
        </>
      }
    >
      <div className="profile-columns">
        <div className="profile-picture">
          {choice.kind === "file" ? (
            <Cropper image={choice.image} crop={choice.crop} onCrop={(crop) => setChoice({ ...choice, crop })} />
          ) : drawing ? (
            <span className="avatar huge">
              <img src={drawing.url} alt={drawing.label} draggable={false} />
            </span>
          ) : (
            <Avatar person={choice.kind === "remove" ? { ...person, avatar: "" } : person} size="huge" />
          )}
          <label className="file-button">
            <input
              className="visually-hidden"
              type="file"
              accept={FILE_TYPES.join(",")}
              onChange={(e) => {
                const file = e.target.files?.[0];
                if (file) {
                  void pickFile(file);
                }
                e.target.value = "";
              }}
            />
            <span className="button">Choose a picture…</span>
          </label>
          <button disabled={!hasPicture} onClick={() => setChoice({ kind: "remove" })}>
            Remove
          </button>
        </div>
        <div className="profile-fields">
          <label>
            <strong>Display name</strong>
            <input
              autoFocus
              value={name}
              aria-describedby="display-name-count"
              aria-invalid={nameCount > MAX_DISPLAY_NAME}
              onChange={(e) => setName(e.target.value)}
            />
          </label>
          <p id="display-name-count" className={nameCount > MAX_DISPLAY_NAME ? "hint field-error" : "hint"}>
            Shown instead of your username; empty to show the username. {nameCount} of {MAX_DISPLAY_NAME} characters.
          </p>
          <label>
            <strong>Personal message</strong>
            <input
              value={message}
              aria-describedby="personal-message-count"
              aria-invalid={count > MAX_PERSONAL_MESSAGE}
              onChange={(e) => setMessage(e.target.value)}
            />
          </label>
          <p id="personal-message-count" className={count > MAX_PERSONAL_MESSAGE ? "hint field-error" : "hint"}>
            Shown under your name. {count} of {MAX_PERSONAL_MESSAGE} characters.
          </p>
          <strong>Or pick one of these</strong>
          <div className="drawings">
            {DRAWINGS.map((d) => (
              <button
                key={d.name}
                className="drawing"
                aria-label={d.label}
                title={d.label}
                aria-pressed={drawing?.name === d.name}
                onClick={() => setChoice({ kind: "drawing", name: d.name })}
              >
                <img src={d.url} alt="" draggable={false} />
              </button>
            ))}
          </div>
          <p className="hint">Your picture and message are not encrypted: the server can read them, like your name.</p>
        </div>
      </div>
      {error && (
        <p className="notice" role="alert">
          {error}
        </p>
      )}
    </Dialog>
  );
}

/** Shows the kept square itself: the picture moves and grows under a fixed frame. */
function Cropper({ image, crop, onCrop }: { image: ImageBitmap; crop: Crop; onCrop: (crop: Crop) => void }) {
  const canvas = useRef<HTMLCanvasElement>(null);
  useEffect(() => {
    const element = canvas.current;
    const context = element?.getContext("2d");
    if (element && context) {
      context.clearRect(0, 0, element.width, element.height);
      context.drawImage(image, crop.x, crop.y, crop.side, crop.side, 0, 0, element.width, element.height);
    }
  }, [image, crop]);
  const small = smallestSide(image);
  const large = largestSide(image);
  return (
    <>
      <span className="avatar huge">
        <canvas
          ref={canvas}
          width={256}
          height={256}
          tabIndex={0}
          role="img"
          aria-label="The part of the picture to keep. The arrows move it, plus and minus change its size."
          onPointerDown={(e) => e.currentTarget.setPointerCapture(e.pointerId)}
          onPointerMove={(e) => {
            if (e.currentTarget.hasPointerCapture(e.pointerId)) {
              const scale = crop.side / e.currentTarget.clientWidth;
              onCrop(moveCrop(crop, image, -e.movementX * scale, -e.movementY * scale));
            }
          }}
          onWheel={(e) => onCrop(resizeCrop(crop, image, crop.side * (e.deltaY > 0 ? 1.1 : 0.9)))}
          onKeyDown={(e) => {
            const next = cropAfterKey(crop, image, e.key);
            if (next) {
              e.preventDefault();
              onCrop(next);
            }
          }}
        />
      </span>
      <label className="zoom">
        Zoom
        <input
          type="range"
          min={small}
          max={large}
          // To the right is closer: a smaller square.
          value={small + large - crop.side}
          disabled={small === large}
          onChange={(e) => onCrop(resizeCrop(crop, image, small + large - Number(e.target.value)))}
        />
      </label>
      <p className="hint">Drag the picture to move it.</p>
    </>
  );
}
