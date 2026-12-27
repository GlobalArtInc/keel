import { ChangeDetectionStrategy, Component, computed, input } from '@angular/core';
import { isIconName } from '@globalart/keel/forms';
import { PhxIconComponent, type PhxIconName } from '@globalart/phoenix-ui';

const FALLBACK: PhxIconName = 'key-round';

@Component({
  selector: 'keel-method-icon',
  imports: [PhxIconComponent],
  template: `
    @switch (kind()) {
      @case ('google') {
        <svg viewBox="0 0 24 24" [attr.width]="size()" [attr.height]="size()">
          <path
            fill="#4285F4"
            d="M23.49 12.27c0-.79-.07-1.54-.19-2.27H12v4.51h6.47c-.29 1.48-1.14 2.73-2.4 3.58v3h3.86c2.26-2.09 3.56-5.17 3.56-8.82z"
          />
          <path
            fill="#34A853"
            d="M12 24c3.24 0 5.95-1.08 7.93-2.91l-3.86-3c-1.08.72-2.45 1.16-4.07 1.16-3.13 0-5.78-2.11-6.73-4.96H1.29v3.09C3.26 21.3 7.31 24 12 24z"
          />
          <path
            fill="#FBBC05"
            d="M5.27 14.29c-.25-.72-.38-1.49-.38-2.29s.14-1.57.38-2.29V6.62H1.29A11.96 11.96 0 0 0 0 12c0 1.94.47 3.77 1.29 5.38l3.98-3.09z"
          />
          <path
            fill="#EA4335"
            d="M12 4.75c1.77 0 3.35.61 4.6 1.8l3.42-3.42C17.95 1.19 15.24 0 12 0 7.31 0 3.26 2.7 1.29 6.62l3.98 3.09C6.22 6.86 8.87 4.75 12 4.75z"
          />
        </svg>
      }
      @case ('microsoft') {
        <svg viewBox="0 0 24 24" [attr.width]="size()" [attr.height]="size()">
          <path fill="#F25022" d="M1 1h10.5v10.5H1z" />
          <path fill="#7FBA00" d="M12.5 1H23v10.5H12.5z" />
          <path fill="#00A4EF" d="M1 12.5h10.5V23H1z" />
          <path fill="#FFB900" d="M12.5 12.5H23V23H12.5z" />
        </svg>
      }
      @case ('apple') {
        <svg viewBox="0 0 24 24" [attr.width]="size()" [attr.height]="size()">
          <path
            fill="currentColor"
            d="M12.15 6.9c-.95 0-2.42-1.08-3.96-1.04a5.86 5.86 0 0 0-4.96 3.01c-2.12 3.68-.55 9.1 1.52 12.09 1.01 1.45 2.21 3.09 3.79 3.04 1.52-.07 2.09-.99 3.94-.99 1.83 0 2.35.99 3.96.95 1.64-.03 2.68-1.48 3.68-2.95a12.2 12.2 0 0 0 1.68-3.42 5.3 5.3 0 0 1-3.23-4.88 5.41 5.41 0 0 1 2.59-4.57 5.55 5.55 0 0 0-4.4-2.38c-2-.16-3.68 1.09-4.61 1.09zM15.53 3.83A5.33 5.33 0 0 0 16.74 0a5.4 5.4 0 0 0-3.55 1.83 5.07 5.07 0 0 0-1.24 3.7 4.49 4.49 0 0 0 3.58-1.7"
          />
        </svg>
      }
      @case ('facebook') {
        <svg viewBox="0 0 24 24" [attr.width]="size()" [attr.height]="size()">
          <circle cx="12" cy="12" r="12" fill="#1877F2" />
          <path
            fill="#fff"
            d="M16.67 15.47 17.2 12h-3.33V9.75c0-.95.47-1.88 1.96-1.88h1.51V4.92s-1.37-.23-2.68-.23c-2.74 0-4.53 1.66-4.53 4.67V12H7.08v3.47h3.05v8.38a12.1 12.1 0 0 0 3.75 0v-8.38h2.79z"
          />
        </svg>
      }
      @case ('github') {
        <svg viewBox="0 0 24 24" [attr.width]="size()" [attr.height]="size()">
          <path
            fill="currentColor"
            d="M12 .3a12 12 0 0 0-3.8 23.38c.6.12.83-.26.83-.57L9 21.07c-3.34.72-4.04-1.61-4.04-1.61-.55-1.39-1.34-1.76-1.34-1.76-1.08-.74.09-.73.09-.73 1.2.09 1.83 1.24 1.83 1.24 1.08 1.83 2.81 1.3 3.5 1 .1-.78.42-1.31.76-1.61-2.67-.3-5.47-1.33-5.47-5.93 0-1.31.47-2.38 1.24-3.22-.14-.3-.54-1.52.1-3.18 0 0 1.01-.32 3.3 1.23a11.5 11.5 0 0 1 6.02 0c2.28-1.55 3.29-1.23 3.29-1.23.64 1.66.24 2.88.12 3.18a4.65 4.65 0 0 1 1.23 3.22c0 4.61-2.8 5.63-5.48 5.92.42.36.81 1.1.81 2.22l-.01 3.29c0 .31.2.69.82.57A12 12 0 0 0 12 .3"
          />
        </svg>
      }
      @case ('gitlab') {
        <svg viewBox="0 0 24 24" [attr.width]="size()" [attr.height]="size()">
          <path
            fill="#FC6D26"
            d="m23.6 9.59-.03-.09-3.27-8.52a.85.85 0 0 0-1.62.09l-2.2 6.75H7.54l-2.2-6.75A.83.83 0 0 0 3.71.98L.43 9.5l-.03.09a6.07 6.07 0 0 0 2.01 7l.01.01.03.02 4.98 3.73 2.46 1.86 1.5 1.13a1 1 0 0 0 1.22 0l1.5-1.13 2.46-1.86 5.01-3.75h.01a6.07 6.07 0 0 0 2.01-7.01z"
          />
        </svg>
      }
      @case ('passkey') {
        <svg class="drawn" viewBox="0 0 24 24" [attr.width]="size()" [attr.height]="size()">
          <path d="M12 10a2 2 0 0 0-2 2c0 1.02-.1 2.51-.26 4" />
          <path d="M14 13.12c0 2.38 0 6.38-1 8.88" />
          <path d="M17.29 21.02c.12-.6.43-2.3.5-3.02" />
          <path d="M2 12a10 10 0 0 1 18-6" />
          <path d="M2 16h.01" />
          <path d="M21.8 16c.2-2 .131-5.354 0-6" />
          <path d="M5 19.5C5.5 18 6 15 6 12a6 6 0 0 1 .34-2" />
          <path d="M8.65 22c.21-.66.45-1.32.57-2" />
          <path d="M9 6.8a6 6 0 0 1 9 5.2v2" />
        </svg>
      }
      @case ('phone') {
        <svg class="drawn" viewBox="0 0 24 24" [attr.width]="size()" [attr.height]="size()">
          <rect width="14" height="20" x="5" y="2" rx="2" ry="2" />
          <path d="M12 18h.01" />
        </svg>
      }
      @default {
        <phx-icon [name]="named()" [size]="size()" />
      }
    }
  `,
  styles: `
    :host {
      display: inline-flex;
      flex-shrink: 0;
      line-height: 0;
    }
    .drawn {
      fill: none;
      stroke: currentColor;
      stroke-width: 1.75;
      stroke-linecap: round;
      stroke-linejoin: round;
    }
  `,
  host: {
    'aria-hidden': 'true',
    '[attr.data-kind]': 'kind()',
  },
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelMethodIconComponent {
  readonly kind = input.required<string>();
  readonly size = input(20);

  protected readonly named = computed<PhxIconName>(() => {
    const kind = this.kind();
    return isIconName(kind) ? kind : FALLBACK;
  });
}
