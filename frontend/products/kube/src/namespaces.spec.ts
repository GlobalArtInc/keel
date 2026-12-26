import { TestBed } from '@angular/core/testing';
import { KeelClient } from '@globalart/keel/client';
import { KeelMockClient } from '@globalart/keel/testing';
import { providePhoenixIcons } from '@globalart/phoenix-ui';
import {
  isPastedList,
  pastedNames,
  pickerRows,
  readCount,
  type PickerState,
  type ReadState,
} from './shared/namespaces';
import { KubeNamespacesComponent } from './shared/namespaces.component';
import { namespaceChoices } from './shared/namespaces.fixtures';

const CHOICES = namespaceChoices(5);

function state(given: Partial<PickerState>): PickerState {
  return {
    choices: CHOICES,
    value: [],
    pinned: [],
    query: '',
    partial: false,
    addable: true,
    ...given,
  };
}

function names(given: Partial<PickerState>): string[] {
  return pickerRows(state(given)).map((row) => `${row.kind}:${row.name}`);
}

function render(count: number, held: string[] = []) {
  TestBed.configureTestingModule({
    imports: [KubeNamespacesComponent],
    providers: [providePhoenixIcons(), { provide: KeelClient, useValue: new KeelMockClient({}) }],
  });
  const fixture = TestBed.createComponent(KubeNamespacesComponent);
  fixture.componentRef.setInput('label', 'Namespaces');
  fixture.componentRef.setInput('choices', namespaceChoices(count));
  const changed = jest.fn();
  fixture.componentInstance.registerOnChange(changed);
  fixture.componentInstance.writeValue(held);
  fixture.detectChanges();
  const element: HTMLElement = fixture.nativeElement;
  const input = () => element.querySelector<HTMLInputElement>('input.find');
  const press = (key: string) => {
    input()?.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }));
    fixture.detectChanges();
  };
  const type = (text: string) => {
    const field = input();
    if (field !== null) {
      field.value = text;
      field.dispatchEvent(new Event('input'));
    }
    fixture.detectChanges();
  };
  const click = (selector: string) => {
    element.querySelector<HTMLElement>(selector)?.click();
    fixture.detectChanges();
  };
  return { fixture, element, changed, input, press, type, click };
}

function paste(target: Element | null, text: string): void {
  const event = new Event('paste', { bubbles: true, cancelable: true });
  Object.defineProperty(event, 'clipboardData', { value: { getData: () => text } });
  target?.dispatchEvent(event);
}

describe('the choice of namespaces', () => {
  afterEach(() => TestBed.resetTestingModule());

  it('keeps the chosen ones on top and marks those the cluster lacks', () => {
    const rows = pickerRows(state({ value: ['data', 'gone'], pinned: ['data', 'gone'] }));
    expect(rows.slice(0, 2).map((row) => [row.name, row.selected, row.absent])).toEqual([
      ['data', true, false],
      ['gone', true, true],
    ]);
    expect(pickerRows(state({ pinned: ['gone'], partial: true }))[0].absent).toBe(false);
  });

  it('offers to add only a well formed name that is not listed', () => {
    expect(names({ query: 'shop-new' })).toEqual(['add:shop-new']);
    expect(names({ query: 'Shop New' })).toEqual([]);
    expect(names({ query: 'data' })).toEqual(['name:data']);
    expect(names({ query: 'shop-new', addable: false })).toEqual([]);
  });

  it('takes names out of the output of kubectl', () => {
    expect(pastedNames('namespace/shop\nnamespace/data\n\nshop')).toEqual(['shop', 'data']);
    expect(isPastedList('namespace/shop')).toBe(true);
    expect(isPastedList('shop')).toBe(false);
  });

  it('counts what will be read and ignores names the cluster lacks', () => {
    const given: ReadState = {
      mode: 'except',
      chosen: ['data', 'gone'],
      choices: CHOICES,
      total: 5,
      partial: false,
    };
    expect(readCount(given)).toEqual({ read: 4, total: 5, rest: 1 });
    expect(readCount({ ...given, mode: 'only' })).toEqual({ read: 1, total: 5, rest: 4 });
    expect(readCount({ ...given, mode: 'all' })).toBeNull();
    expect(readCount({ ...given, total: null })).toBeNull();
  });

  it('is worked from the keyboard of the search field', () => {
    const { element, changed, input, press, type } = render(5);
    const active = () => input()?.getAttribute('aria-activedescendant');

    press('ArrowDown');
    expect(active()).toContain('billing-stage');
    press('Enter');
    expect(changed).toHaveBeenLastCalledWith(['billing-stage']);
    expect(
      element.querySelector('[data-name="billing-stage"]')?.getAttribute('aria-selected'),
    ).toBe('true');

    type('shop-new');
    press('Enter');
    expect(changed).toHaveBeenLastCalledWith(['billing-stage', 'shop-new']);
    expect(input()?.value).toBe('');
    expect(element.querySelector('[role="option"]')?.getAttribute('data-name')).toBe(
      'billing-stage',
    );
  });

  it('selects all that were found, clears and takes a pasted list', () => {
    const { changed, input, type, click } = render(5);

    type('billing');
    click('button.select-all');
    expect(changed).toHaveBeenLastCalledWith(['billing-prod', 'billing-stage']);
    click('button.clear');
    expect(changed).toHaveBeenLastCalledWith([]);

    paste(input(), 'namespace/shop\nnamespace/data\n');
    expect(changed).toHaveBeenLastCalledWith(['shop', 'data']);
  });

  it('draws only a window of five hundred names', () => {
    const { element, input } = render(500);
    const lists = element.querySelectorAll('[role="listbox"]');
    expect(lists).toHaveLength(1);
    expect(lists[0].tagName).toBe('CDK-VIRTUAL-SCROLL-VIEWPORT');
    expect(lists[0].getAttribute('tabindex')).toBe('0');
    expect(input()?.getAttribute('aria-controls')).toBe(lists[0].id);
    expect(element.querySelectorAll('[role="option"]').length).toBeLessThan(100);
    expect(element.querySelector('.footer .count')?.textContent).toContain(
      'kube.cluster.picker.chosenOf',
    );
  });

  it.each([5, 500])('is worked from the keyboard of the list of %i names', (count) => {
    const { fixture, element, changed } = render(count);
    const list = element.querySelector<HTMLElement>('[role="listbox"]');
    const press = (key: string) => {
      list?.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }));
      fixture.detectChanges();
    };

    const second = fixture.componentInstance.rows()[1].name;

    press('ArrowDown');
    press('Enter');

    expect(changed).toHaveBeenLastCalledWith([second]);
    expect(list?.getAttribute('aria-activedescendant')).toContain(second);
  });

  it('falls back to a field of tags that takes a pasted list', () => {
    const { fixture, element, changed } = render(5);
    fixture.componentRef.setInput('choices', null);
    fixture.componentRef.setInput('reason', 'no right');
    fixture.detectChanges();

    expect(element.querySelector('.reason')?.textContent).toContain('no right');
    expect(element.querySelector('phx-tags-field input')?.getAttribute('placeholder')).toBe(
      'kube.cluster.reads.namespaces',
    );
    paste(element.querySelector('phx-tags-field input'), 'namespace/shop\nnamespace/data');
    expect(changed).toHaveBeenLastCalledWith(['shop', 'data']);
  });
});
