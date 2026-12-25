import { signal } from '@angular/core';
import { ComponentFixture, TestBed } from '@angular/core/testing';
import { KeelI18n } from '@globalart/keel/client';
import { format, lookup } from '@globalart/keel/meta';
import { PhxConfirmService, providePhoenixIcons } from '@globalart/phoenix-ui';
import { Subject } from 'rxjs';
import en from '../../../../../crates/kernel/i18n/en.json';
import type { KeelDuplex, KeelDuplexState } from './duplex';
import { KEEL_TERMINAL_ENGINE, type KeelTerminalEngine } from './engine';
import { arrowSequence, cleanPaste, harden, openLink, withControl } from './guard';
import { KEEL_TERMINAL_VERSION } from './public-api';
import { KeelTerminalComponent } from './terminal.component';
import { version } from '../../package.json';

const ESC = String.fromCharCode(27);
const BEL = String.fromCharCode(7);

class FakeTerminal {
  cols = 100;
  rows = 30;
  options: Record<string, unknown> = {};
  modes = { applicationCursorKeysMode: false };
  textarea: HTMLTextAreaElement | undefined;
  readonly written: string[] = [];
  readonly pasted: string[] = [];
  private data: (data: string) => void = () => undefined;
  readonly parser = { registerOscHandler: () => undefined };

  type(data: string): void {
    this.data(data);
  }

  onData(listener: (data: string) => void): void {
    this.data = listener;
  }

  onBinary(): void {
    return;
  }

  onResize(): void {
    return;
  }

  onSelectionChange(): void {
    return;
  }

  open(mount: HTMLElement): void {
    this.textarea = mount.appendChild(document.createElement('textarea'));
  }

  write(bytes: Uint8Array, done: () => void): void {
    this.written.push(new TextDecoder().decode(bytes));
    done();
  }

  paste(text: string): void {
    this.pasted.push(text);
  }

  loadAddon(): void {
    return;
  }

  attachCustomKeyEventHandler(): void {
    return;
  }

  focus(): void {
    return;
  }

  reset(): void {
    return;
  }

  dispose(): void {
    return;
  }
}

describe('the terminal guard', () => {
  it('carries the version of the package', () => {
    expect(KEEL_TERMINAL_VERSION).toBe(version);
  });

  it('keeps output away from the title, the clipboard and disguised links', async () => {
    HTMLCanvasElement.prototype.getContext = () => null;
    const { Terminal } = await import('@xterm/xterm');
    const terminal = new Terminal();
    const reached: number[] = [];
    for (const code of [8, 52]) {
      terminal.parser.registerOscHandler(code, () => {
        reached.push(code);
        return true;
      });
    }
    let titles = 0;
    terminal.onTitleChange(() => (titles += 1));
    harden(terminal);

    await new Promise<void>((done) =>
      terminal.write(
        `${ESC}]0;owned${BEL}${ESC}]2;owned${BEL}${ESC}]52;c;cm0=${BEL}` +
          `${ESC}]8;;http://evil.example${BEL}ok`,
        done,
      ),
    );

    expect(titles).toBe(0);
    expect(reached).toEqual([]);
    expect(terminal.buffer.active.getLine(0)?.translateToString(true)).toBe('ok');
    terminal.dispose();
  });

  it('opens http and https only, without an opener', () => {
    const view = { open: jest.fn() };

    expect(openLink('https://example.com/a', view)).toBe(true);
    for (const uri of ['javascript:alert(1)', 'data:text/html,x', 'file:///etc/passwd', 'nope']) {
      expect(openLink(uri, view)).toBe(false);
    }
    expect(view.open.mock.calls).toEqual([
      ['https://example.com/a', '_blank', 'noopener,noreferrer'],
    ]);
  });

  it('drops escapes from pasted text and builds control keys', () => {
    expect(cleanPaste(`ls${ESC}[201~\nrm\t`)).toBe('ls[201~\nrm\t');
    expect(withControl('c')).toBe(String.fromCharCode(3));
    expect(withControl('ls')).toBe('ls');
    expect(arrowSequence('up', false, false)).toBe(`${ESC}[A`);
    expect(arrowSequence('down', true, false)).toBe(`${ESC}OB`);
  });
});

describe('keel-terminal', () => {
  let terminal: FakeTerminal;
  let fixture: ComponentFixture<KeelTerminalComponent>;
  let element: HTMLElement;
  let state: ReturnType<typeof signal<KeelDuplexState>>;
  let output: Subject<Uint8Array>;
  let duplex: KeelDuplex;
  let sent: string[];
  let answer: boolean;
  const confirm = jest.fn(() => Promise.resolve(answer));

  beforeEach(async () => {
    terminal = new FakeTerminal();
    sent = [];
    answer = true;
    confirm.mockClear();
    state = signal<KeelDuplexState>('connecting');
    output = new Subject();
    duplex = {
      input: (bytes) => sent.push(new TextDecoder().decode(bytes)),
      resize: jest.fn(),
      output,
      state,
      close: jest.fn(),
      retry: jest.fn(),
    };
    const engine = {
      terminal: () => terminal,
      fit: () => ({ fit: () => undefined }),
      search: () => ({ clearDecorations: () => undefined }),
      links: () => ({}),
    } as unknown as KeelTerminalEngine;
    TestBed.configureTestingModule({
      providers: [
        providePhoenixIcons(),
        { provide: KEEL_TERMINAL_ENGINE, useValue: () => Promise.resolve(engine) },
        { provide: PhxConfirmService, useValue: { confirm } },
        {
          provide: KeelI18n,
          useValue: {
            t: (key: string, params?: Record<string, unknown>) =>
              format(lookup(en, key) ?? key, params),
          },
        },
      ],
    });
    fixture = TestBed.createComponent(KeelTerminalComponent);
    fixture.componentRef.setInput('duplex', duplex);
    element = fixture.nativeElement;
    fixture.detectChanges();
    output.next(new TextEncoder().encode('early'));
    await settle();
  });

  const settle = async (): Promise<void> => {
    await new Promise((done) => setTimeout(done));
    fixture.detectChanges();
  };
  const become = async (next: KeelDuplexState): Promise<void> => {
    state.set(next);
    await settle();
  };
  const click = async (selector: string): Promise<void> => {
    element.querySelector<HTMLButtonElement>(selector)?.click();
    await settle();
  };

  it('keeps output that came before xterm was loaded', () => {
    output.next(new TextEncoder().encode('later'));

    expect(terminal.written).toEqual(['early', 'later']);
  });

  it('sends typing and the size only while the session is open', async () => {
    terminal.type('a');
    expect(sent).toEqual([]);
    expect(duplex.resize).not.toHaveBeenCalled();

    await become('open');
    terminal.type('b');
    await click('[data-key="control"]');
    terminal.type('c');

    expect(sent).toEqual(['b', String.fromCharCode(3)]);
    expect(duplex.resize).toHaveBeenCalledWith(100, 30);
  });

  it('asks before pasting text that would run at once', async () => {
    await become('open');
    await fixture.componentInstance.paste('echo one');
    expect(confirm).not.toHaveBeenCalled();

    answer = false;
    await fixture.componentInstance.paste('rm a\nrm b');
    answer = true;
    await fixture.componentInstance.paste('rm c\n');

    expect(confirm).toHaveBeenCalledTimes(2);
    expect(terminal.pasted).toEqual(['echo one', 'rm c\n']);
  });

  it('takes a paste event away from xterm', async () => {
    await become('open');
    const reached = jest.fn();
    terminal.textarea?.addEventListener('paste', reached);
    const event = new Event('paste', { bubbles: true, cancelable: true });
    Object.defineProperty(event, 'clipboardData', { value: { getData: () => 'a\nb' } });
    answer = false;
    terminal.textarea?.dispatchEvent(event);
    await settle();

    expect(reached).not.toHaveBeenCalled();
    expect(event.defaultPrevented).toBe(true);
    expect(confirm).toHaveBeenCalledTimes(1);
    expect(terminal.pasted).toEqual([]);
  });

  it('closes the session and offers to try again once it has ended', async () => {
    await become('open');
    expect(element.querySelector('[data-ended]')).toBeNull();
    await click('[data-action="close"]');
    expect(duplex.close).toHaveBeenCalled();

    await become('closed');
    expect(element.querySelector('[data-ended] p')?.textContent).toBe('The session has ended');
    await click('[data-action="retry"]');
    expect(duplex.retry).toHaveBeenCalled();
  });

  it('shows the end when the output fails and listens again after a retry', async () => {
    await become('open');
    const subscribe = jest.spyOn(output, 'subscribe');
    output.error(new Error('gone'));
    await settle();
    expect(element.querySelector('[data-ended]')).not.toBeNull();

    await click('[data-action="retry"]');

    expect(subscribe).toHaveBeenCalledTimes(1);
  });
});
