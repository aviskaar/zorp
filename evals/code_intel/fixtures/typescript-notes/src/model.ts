export interface Store {
  get(id: string): Note | undefined;
}

export class Note {
  constructor(public id: string, public body: string) {}

  title(): string {
    return firstLine(this.body);
  }
}

export function firstLine(s: string): string {
  return s.split("\n")[0];
}
