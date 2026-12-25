import { signal, type WritableSignal } from '@angular/core';
import { ComponentFixture, TestBed } from '@angular/core/testing';
import { KeelI18n } from '@globalart/keel/client';
import { format, lookup } from '@globalart/keel/meta';
import { providePhoenixIcons } from '@globalart/phoenix-ui';
import type { Terminal as XTerm } from '@xterm/xterm';
import { Subject } from 'rxjs';
import en from '../../../../../crates/kernel/i18n/en.json';
import type { KeelDuplex, KeelDuplexState } from './duplex';
import { KEEL_TERMINAL_ENGINE, type KeelTerminalEngine } from './engine';
import { arrowSequence, cleanPaste, harden, openLink, pasteLines, withControl } from './guard';
import { KEEL_TERMINAL_VERSION } from './public-api';
import { KeelTerminalComponent } from './terminal.component';
import { version } from '../../package.json';

const ESC = String.fromCharCode(27);
const BEL = String.fromCharCode(7);

type KeyHandler = (event: KeyboardEvent) => boolean;

interface PressedKey {
  key: string;
}

interface Stream {
  duplex: KeelDuplex;
  output: Subject<Uint8Array>;
  state: WritableSignal<KeelDuplexState>;
  sent: string[];
}

function encode(text: string): Uint8Array {
  return new TextEncoder().encode(text);
}

function stream(initial: KeelDuplexState): Stream {
  const state = signal(initial);
  const output = new Subject<Uint8Array>();
  const sent: string[] = [];
  return {
    state,
    output,
    sent,
    duplex: {
      input: (bytes) => sent.push(new TextDecoder().decode(bytes)),
      resize: jest.fn(),
      output,
      state,
      close: jest.fn(),
      retry: jest.fn(),
    },
  };
}

function flushed(terminal: XTerm): Promise<void> {
  return new Promise((done) => terminal.write('', done));
}

class FakeTerminal {
  cols = 100;
  rows = 30;
  options: Record<string, unknown> = {};
  modes = { applicationCursorKeysMode: false };
  textarea: HTMLTextAreaElement | undefined;
  readonly written: string[] = [];
  readonly parser = {
    registerOscHandler: () => undefined,
    registerCsiHandler: () => undefined,
    registerDcsHandler: () => undefined,
  };
  private data: (data: string) => void = () => undefined;
  private binary: (data: string) => void = () => undefined;
  private key: (event: PressedKey) => void = () => undefined;
  private handler: KeyHandler = () => true;

  get element(): HTMLElement | undefined {
    return this.textarea;
  }

  type(data: string): void {
    this.data(data);
  }

  typeBinary(data: string): void {
    this.binary(data);
  }

  press(key: string): void {
    this.key({ key });
    this.data(key);
  }

  keydown(init: KeyboardEventInit): boolean {
    return this.handler(new KeyboardEvent('keydown', init));
  }

  onKey(listener: (event: PressedKey) => void): void {
    this.key = listener;
  }

  onData(listener: (data: string) => void): void {
    this.data = listener;
  }

  onBinary(listener: (data: string) => void): void {
    this.binary = listener;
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
    this.data(text.replace(/\n/g, '\r'));
  }

  loadAddon(): void {
    return;
  }

  attachCustomKeyEventHandler(handler: KeyHandler): void {
    this.handler = handler;
  }

  focus(): void {
    this.textarea?.focus();
  }

  dispose(): void {
    this.textarea?.remove();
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

  it('answers where the cursor is and what the terminal is, and nothing a shell could redirect', async () => {
    HTMLCanvasElement.prototype.getContext = () => null;
    const { Terminal } = await import('@xterm/xterm');
    const terminal = new Terminal();
    const answers: string[] = [];
    const reached: number[] = [];
    const colors = [4, 10, 11, 12, 104, 110, 111, 112];
    for (const code of colors) {
      terminal.parser.registerOscHandler(code, () => {
        reached.push(code);
        return true;
      });
    }
    terminal.onData((data) => answers.push(data));
    harden(terminal);
    const questions = colors.map((code) => `${ESC}]${code};?${BEL}`).join('');

    await new Promise<void>((done) =>
      terminal.write(
        `${questions}${ESC}P$qm${ESC}\\${ESC}[?2026$p${ESC}[4$p${ESC}[>c${ESC}[>0c` +
          `${ESC}[5n${ESC}[6n${ESC}[c`,
        done,
      ),
    );

    expect(reached).toEqual([]);
    expect(answers).toEqual([`${ESC}[0n`, `${ESC}[1;1R`, `${ESC}[?1;2c`]);
    terminal.dispose();
  });

  it('spells out what cannot be seen in a paste and marks the lines that run', () => {
    const hidden = String.fromCodePoint(0x202e, 0x2028, 0x200b, 0xa0);

    expect(pasteLines(`a${hidden}b\tc\nd`)).toEqual([
      {
        parts: [
          { text: 'a', unseen: false },
          { text: '<U+202E><U+2028><U+200B><U+00A0>', unseen: true },
          { text: 'b', unseen: false },
          { text: '<U+0009>', unseen: true },
          { text: 'c', unseen: false },
        ],
        runs: true,
      },
      { parts: [{ text: 'd', unseen: false }], runs: false },
    ]);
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
  let make: () => FakeTerminal | XTerm;
  let fixture: ComponentFixture<KeelTerminalComponent>;
  let element: HTMLElement;
  let state: WritableSignal<KeelDuplexState>;
  let output: Subject<Uint8Array>;
  let duplex: KeelDuplex;
  let sent: string[];

  beforeEach(async () => {
    make = () => {
      terminal = new FakeTerminal();
      return terminal;
    };
    ({ duplex, output, state, sent } = stream('connecting'));
    const engine = {
      terminal: () => make(),
      fit: () => ({ fit: () => undefined }),
      search: () => ({ clearDecorations: () => undefined }),
      links: () => ({}),
    } as unknown as KeelTerminalEngine;
    TestBed.configureTestingModule({
      providers: [
        providePhoenixIcons(),
        { provide: KEEL_TERMINAL_ENGINE, useValue: () => Promise.resolve(engine) },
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
    output.next(encode('early'));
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
  const click = async (selector: string, root: ParentNode = element): Promise<void> => {
    root.querySelector<HTMLButtonElement>(selector)?.click();
    await settle();
  };
  const question = (): HTMLElement | null => document.querySelector('keel-terminal-paste');
  const answer = (action: 'confirm' | 'cancel'): Promise<void> =>
    click(`keel-terminal-paste [data-action="${action}"]`, document);
  const shown = (): (string | null)[] =>
    Array.from(document.querySelectorAll('keel-terminal-paste .code'), (line) => line.textContent);
  const drawWithXterm = async (): Promise<XTerm[]> => {
    HTMLCanvasElement.prototype.getContext = () => null;
    const { Terminal } = await import('@xterm/xterm');
    const drawn: XTerm[] = [];
    make = () => {
      const real = new Terminal();
      real.open = () => undefined;
      real.loadAddon = () => undefined;
      drawn.push(real);
      return real;
    };
    return drawn;
  };

  it('keeps output that came before xterm was loaded', () => {
    output.next(encode('later'));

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

  it('pastes one line at once and shows all of a longer text before sending that very text', async () => {
    await become('open');
    await fixture.componentInstance.paste('echo one');
    expect(sent).toEqual(['echo one']);

    const lines = Array.from({ length: 61 }, (_, index) => `echo ${index}`);
    lines[10] = `echo ${'x'.repeat(5000)}`;
    lines[60] = `echo ${String.fromCodePoint(0x202e)}gpj.sh`;
    void fixture.componentInstance.paste(lines.join('\n'));
    await settle();

    expect(shown()).toEqual([
      ...lines.slice(0, 60).map((line) => `${line}↵`),
      'echo <U+202E>gpj.sh',
    ]);
    const cancel = question()?.querySelector('[data-action="cancel"]');
    expect(cancel?.hasAttribute('cdkFocusInitial')).toBe(true);
    expect(sent).toHaveLength(1);
    await answer('confirm');
    expect(sent.slice(1)).toEqual([lines.join('\r')]);
  });

  it('refuses a text over 200 lines or 64 KiB and says why', async () => {
    await become('open');
    const refusal = (): string => element.querySelector('.problem')?.textContent?.trim() ?? '';

    for (const [text, reason] of [
      ['a\n'.repeat(201), 'Lines in the text: 201, size: 1 KiB'],
      ['a'.repeat(64 * 1024 + 1), 'Lines in the text: 1, size: 65 KiB'],
    ]) {
      await fixture.componentInstance.paste(text);
      await settle();
      expect(refusal()).toContain(reason);
      expect(question()).toBeNull();
    }
    expect(sent).toEqual([]);

    void fixture.componentInstance.paste('a\n'.repeat(200));
    await settle();
    expect(refusal()).toBe('');
    expect(shown()).toHaveLength(200);
  });

  it('takes a paste event away from xterm', async () => {
    await become('open');
    const reached = jest.fn();
    terminal.textarea?.addEventListener('paste', reached);
    const event = new Event('paste', { bubbles: true, cancelable: true });
    Object.defineProperty(event, 'clipboardData', { value: { getData: () => 'a\nb' } });
    terminal.textarea?.dispatchEvent(event);
    await settle();

    expect(reached).not.toHaveBeenCalled();
    expect(event.defaultPrevented).toBe(true);
    expect(shown()).toEqual(['a↵', 'b']);
    await answer('cancel');
    expect(sent).toEqual([]);
  });

  it('asks about several lines that came past the paste event', async () => {
    await become('open');
    terminal.type('rm a\rrm b\n');
    await settle();

    expect(sent).toEqual([]);
    expect(shown()).toEqual(['rm a↵', 'rm b↵']);
    await answer('confirm');
    expect(sent).toEqual(['rm a\rrm b\r']);
  });

  it('drops a control character hidden in composed text', async () => {
    await become('open');
    terminal.type(`rm a${String.fromCharCode(15)}`);
    await settle();

    expect(question()).toBeNull();
    expect(sent).toEqual(['rm a']);
  });

  it('lets keys, composed words and answers through without a question', async () => {
    await become('open');
    const keys = ['\r', `${ESC}\r`, `${ESC}[A`, `${ESC}[15~`, `${ESC}${String.fromCharCode(127)}`];
    for (const key of keys) {
      terminal.press(key);
    }
    const data = ['日本語', `${ESC}[24;80R`, `${ESC}OA${ESC}OA`];
    for (const text of data) {
      terminal.type(text);
    }
    await settle();

    expect(question()).toBeNull();
    expect(sent).toEqual([...keys, ...data]);
  });

  it('sends mouse reports made of numbers and drops those made of characters', async () => {
    await become('open');
    terminal.type(`${ESC}[<0;30;5M`);
    terminal.typeBinary(`${ESC}[M >%`);

    expect(sent).toEqual([`${ESC}[<0;30;5M`]);
  });

  it('withdraws the question and sends nothing when the stream changes under it', async () => {
    await become('open');
    void fixture.componentInstance.paste('rm a\nrm b');
    await settle();
    expect(question()).not.toBeNull();

    const next = stream('open');
    fixture.componentRef.setInput('duplex', next.duplex);
    fixture.detectChanges();
    await settle();

    expect(question()).toBeNull();
    expect([...sent, ...next.sent]).toEqual([]);
  });

  it('keeps answers to output that is still queued away from the next stream', async () => {
    const drawn = await drawWithXterm();
    const [first, second] = [stream('open'), stream('open')];
    fixture.componentRef.setInput('duplex', first.duplex);
    fixture.detectChanges();
    first.output.next(encode(`secret${ESC}[6n`));
    fixture.componentRef.setInput('duplex', second.duplex);
    fixture.detectChanges();
    second.output.next(encode('ready'));
    await flushed(drawn[1]);

    expect(drawn).toHaveLength(2);
    expect([...first.sent, ...second.sent]).toEqual([]);
    expect(drawn[1].buffer.active.getLine(0)?.translateToString(true)).toBe('ready');
  });

  it('tries again on a clean terminal', async () => {
    const drawn = await drawWithXterm();
    const next = stream('open');
    fixture.componentRef.setInput('duplex', next.duplex);
    fixture.detectChanges();
    next.output.next(encode(`old${ESC}[?1049h${ESC}]0;never closed`));
    await flushed(drawn[0]);
    expect(drawn[0].buffer.active.type).toBe('alternate');

    next.state.set('closed');
    await settle();
    await click('[data-action="retry"]');
    expect(next.duplex.retry).toHaveBeenCalledTimes(1);
    next.output.next(encode('new'));
    await flushed(drawn[1]);

    expect(drawn[1].buffer.active.type).toBe('normal');
    expect(drawn[1].buffer.active.getLine(0)?.translateToString(true)).toBe('new');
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

  it('drops the note of its host once the session has ended', async () => {
    await become('open');
    expect(element.querySelector('[data-hint]')).not.toBeNull();

    await become('closed');

    expect(element.querySelector('[data-hint]')).toBeNull();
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

  it('leaves Tab to the shell and goes out by Ctrl+Shift+Enter to a place that does nothing', async () => {
    await become('open');
    terminal.focus();
    expect(terminal.keydown({ key: 'Tab', code: 'Tab' })).toBe(true);

    terminal.keydown({ key: 'Enter', code: 'Enter', ctrlKey: true, shiftKey: true });

    expect(document.activeElement).toBe(element.querySelector('.foot'));
    expect(sent).toEqual([]);
  });

  it('moves to Try again at the end, which the rest of a typed line does not press', async () => {
    await become('open');
    terminal.focus();
    terminal.press('\r');
    await become('closed');
    const again = element.querySelector<HTMLElement>('[data-action="retry"]');
    const swallowed = (key: string): boolean => {
      const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true });
      again?.dispatchEvent(event);
      return event.defaultPrevented;
    };

    expect(document.activeElement).toBe(again);
    expect(terminal.keydown({ key: 'Tab', code: 'Tab' })).toBe(false);
    expect(['r', 'm', ' ', 'x', 'Enter'].map(swallowed)).toEqual([true, true, true, true, true]);
    expect(['Enter', ' '].map(swallowed)).toEqual([false, false]);
  });
});
