/**
 * Files waiting to go out with the next message.
 *
 * They are held in the page and nothing leaves it until the message does:
 * the turn request carries them, and the server decides where they are
 * saved. The limits here are the server's own, checked early so a person
 * hears about a file that is too large before they send. The server checks
 * again.
 *
 * A file name is whatever the file was called, which can be anything. It
 * goes on the page through `textContent`, like every other string here.
 */

export const MAX_FILES = 10;
export const MAX_FILE_BYTES = 20 * 1024 * 1024;
export const MAX_TOTAL_BYTES = 50 * 1024 * 1024;

/** The images a model can be shown, and so the ones worth a thumbnail. */
const THUMBNAILS = new Set(["image/png", "image/jpeg", "image/gif", "image/webp"]);

/** One attached file as the turn request carries it. */
export interface UploadFile {
  name: string;
  /** Base64. */
  data: string;
}

/** Makes and drops the URLs thumbnails load from. A seam for the tests. */
export interface ObjectUrls {
  createObjectURL(file: File): string;
  revokeObjectURL(url: string): void;
}

export class PendingAttachments {
  private files: File[] = [];
  private urls: string[] = [];
  private readonly doc: Document;
  private readonly list: HTMLElement;
  private readonly note: HTMLElement;
  private readonly objectUrls: ObjectUrls;

  constructor(doc: Document, objectUrls: ObjectUrls) {
    const byId = (id: string): HTMLElement => {
      const node = doc.getElementById(id);
      if (!node) {
        throw new Error(`index.html is missing #${id}`);
      }
      return node;
    };
    this.doc = doc;
    this.list = byId("attachment-list");
    this.note = byId("attachment-note");
    this.objectUrls = objectUrls;
  }

  get count(): number {
    return this.files.length;
  }

  /** Add what fits, and say which files did not and why. */
  add(files: Iterable<File>): void {
    const refused: string[] = [];
    for (const file of files) {
      const total = this.files.reduce((sum, held) => sum + held.size, 0);
      if (this.files.length >= MAX_FILES) {
        refused.push(`${file.name}: a message can carry up to ${MAX_FILES} files.`);
      } else if (file.size > MAX_FILE_BYTES) {
        refused.push(`${file.name} is over the 20 MB limit for one file.`);
      } else if (total + file.size > MAX_TOTAL_BYTES) {
        refused.push(`${file.name} would take this message over 50 MB.`);
      } else {
        this.files.push(file);
      }
    }
    this.draw();
    this.say(refused.join(" "));
  }

  /** Hand the files over and forget them: the message is going out. */
  take(): File[] {
    const files = this.files;
    this.files = [];
    this.draw();
    this.say("");
    return files;
  }

  /** Put a line under the chips. An empty string takes it away. */
  say(text: string): void {
    this.note.textContent = text;
    this.note.hidden = text === "";
  }

  private draw(): void {
    for (const url of this.urls) {
      this.objectUrls.revokeObjectURL(url);
    }
    this.urls = [];
    this.list.replaceChildren();
    this.list.hidden = this.files.length === 0;
    this.files.forEach((file, index) => {
      const chip = this.doc.createElement("li");
      chip.className = "attachment-chip";
      if (THUMBNAILS.has(file.type)) {
        const image = this.doc.createElement("img");
        image.className = "attachment-thumb";
        image.alt = "";
        image.src = this.objectUrls.createObjectURL(file);
        this.urls.push(image.src);
        chip.append(image);
      }
      const name = this.doc.createElement("span");
      name.className = "attachment-name";
      name.textContent = file.name;
      name.title = file.name;
      const remove = this.doc.createElement("button");
      remove.type = "button";
      remove.className = "attachment-remove";
      remove.setAttribute("aria-label", `Remove ${file.name}`);
      remove.textContent = "×";
      remove.addEventListener("click", () => {
        this.files.splice(index, 1);
        this.draw();
        this.say("");
      });
      chip.append(name, remove);
      this.list.append(chip);
    });
  }
}

/** The names of the files a sent message carried, or null for none. */
export function attachedNames(doc: Document, names: readonly string[]): HTMLElement | null {
  if (names.length === 0) {
    return null;
  }
  const list = doc.createElement("ul");
  list.className = "msg-files";
  list.setAttribute("aria-label", "Attached files");
  for (const name of names) {
    const item = doc.createElement("li");
    item.className = "attachment-chip";
    item.textContent = name;
    list.append(item);
  }
  return list;
}

/** Read the files for the request. */
export function readUploads(files: readonly File[]): Promise<UploadFile[]> {
  return Promise.all(
    files.map(
      (file) =>
        new Promise<UploadFile>((resolve, reject) => {
          const reader = new FileReader();
          reader.onload = () => {
            // `data:<type>;base64,<data>`, or `data:` alone for an empty file.
            const url = String(reader.result);
            resolve({ name: file.name, data: url.slice(url.indexOf(",") + 1 || url.length) });
          };
          reader.onerror = () => reject(new Error(`Could not read ${file.name}.`));
          reader.readAsDataURL(file);
        }),
    ),
  );
}
