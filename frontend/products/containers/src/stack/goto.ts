const CONTEXT = 4;

function frame(): Promise<void> {
  return new Promise((done) => requestAnimationFrame(() => done()));
}

export async function goToLine(host: HTMLElement, line: number): Promise<void> {
  const content = host.querySelector<HTMLElement>('.cm-content');
  const scroller = host.querySelector<HTMLElement>('.cm-scroller');
  if (content === null || scroller === null) {
    return;
  }
  content.focus();
  const height = content.querySelector('.cm-line')?.getBoundingClientRect().height ?? 0;
  scroller.scrollTop = Math.max(0, line - CONTEXT) * height;
  await frame();
  await frame();
  const numbered = [...host.querySelectorAll<HTMLElement>('.cm-lineNumbers .cm-gutterElement')];
  const first = Number(numbered.find((item) => item.style.visibility !== 'hidden')?.textContent);
  const lines = content.querySelectorAll<HTMLElement>('.cm-line');
  const target = lines[line - (Number.isInteger(first) && first > 0 ? first : 1)];
  if (target === undefined) {
    return;
  }
  host.ownerDocument.getSelection()?.collapse(target, 0);
  target.scrollIntoView({ block: 'center', inline: 'nearest' });
}

export function goToLineOfField(field: HTMLTextAreaElement, line: number): void {
  const lines = field.value.split('\n');
  const at = Math.min(line, lines.length) - 1;
  const start = lines.slice(0, at).reduce((sum, text) => sum + text.length + 1, 0);
  field.focus();
  field.setSelectionRange(start, start);
  field.scrollTop = Math.max(0, line - CONTEXT) * (field.scrollHeight / lines.length);
  field.scrollIntoView({ block: 'center', inline: 'nearest' });
}
