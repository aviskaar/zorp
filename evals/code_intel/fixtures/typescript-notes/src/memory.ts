import { Note, Store } from "./model";

export class MemoryStore implements Store {
  private notes = new Map<string, Note>();

  add(note: Note): void {
    this.notes.set(note.id, note);
    this.touch();
  }

  get(id: string): Note | undefined {
    return this.notes.get(id);
  }

  touch(): void {}
}
