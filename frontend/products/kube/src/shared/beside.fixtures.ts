import { signal } from '@angular/core';

export class FakeAside {
  readonly row = signal<string | null>('one');

  widen(): void {
    return;
  }

  about(): void {
    return;
  }
}
