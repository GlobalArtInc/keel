import { expect, keelTest } from '@globalart/keel/testing/playwright';
import type { Locator, Page } from '@playwright/test';
import { areaLink, openArea } from './system-menu';

const NOTE_LIST = '/f/note.list';
const NOTE_EDIT = '/f/note.edit';
const NOTE_IMPORT = '/f/note.import';
const TAG_LIST = '/f/note.tag.list';
const MAX_LINE = 200;
const DUE_AHEAD_DAYS = 7;
const IMPORTED_TAG = 'imported';
const IMPORTED = ['Delta', 'Epsilon', 'Zeta'];

interface NoteDraft {
  title: string;
  body: string;
  kind: 'memo' | 'todo';
  tags: string[];
}

const NOTES: readonly NoteDraft[] = [
  { title: 'Alpha', body: 'The first note', kind: 'memo', tags: ['one', 'shared'] },
  { title: 'Beta', body: 'The second note', kind: 'todo', tags: ['two', 'shared'] },
  { title: 'Gamma', body: 'The third note', kind: 'todo', tags: ['three'] },
];

const KIND_LABELS: Readonly<Record<NoteDraft['kind'], string>> = {
  memo: 'Memo',
  todo: 'To do',
};

function field(scope: Locator | Page, label: string): Locator {
  return scope.getByRole('group', { name: label, exact: true });
}

function rows(page: Page): Locator {
  return page.locator('phx-list-table .body [role="row"]');
}

function titles(page: Page): Locator {
  return rows(page).locator('[data-column="title"]');
}

function dueAhead(days = DUE_AHEAD_DAYS): string {
  const date = new Date();
  date.setUTCDate(date.getUTCDate() + days);
  return new Intl.DateTimeFormat('en-US', {
    year: 'numeric',
    month: '2-digit',
    day: '2-digit',
    timeZone: 'UTC',
  }).format(date);
}

async function saved(page: Page, func: string, save: () => Promise<void>): Promise<void> {
  const answered = page.waitForResponse(
    (response) =>
      response.url().endsWith(`/api/v1/call/${func}`) && response.request().method() === 'POST',
  );
  await save();
  expect((await answered).ok()).toBe(true);
}

async function openFilter(page: Page, column: string): Promise<Locator> {
  const header = page.locator(`[role="columnheader"][data-column="${column}"]`);
  await header.hover();
  await header.locator('button.cell_filter').click();
  return page.locator('phx-column-filter');
}

async function chooseKind(page: Page, kind: NoteDraft['kind']): Promise<void> {
  await field(page, 'Kind').getByRole('combobox').click();
  await page.getByRole('option', { name: KIND_LABELS[kind], exact: true }).click();
}

async function addTags(scope: Locator | Page, tags: readonly string[]): Promise<void> {
  const input = field(scope, 'Tags').getByRole('textbox');
  for (const tag of tags) {
    await input.fill(tag);
    await input.press('Enter');
  }
}

async function createNote(page: Page, draft: NoteDraft): Promise<void> {
  await page.goto(NOTE_EDIT);
  const form = page.locator('keel-form[data-form="note.edit"][data-mode="create"]');
  await expect(form).toBeVisible();
  await field(form, 'Title').getByRole('textbox').fill(draft.title);
  await field(form, 'Body').getByRole('textbox').fill(draft.body);
  await addTags(form, draft.tags);
  if (draft.kind === 'todo') {
    await expect(field(form, 'Due')).toHaveCount(0);
    await chooseKind(page, 'todo');
    const due = field(form, 'Due').getByRole('textbox');
    await expect(due).toHaveValue(dueAhead());
    for (const days of [DUE_AHEAD_DAYS + 1, DUE_AHEAD_DAYS]) {
      await due.fill(dueAhead(days));
      await due.press('Tab');
      await expect(due).toHaveValue(dueAhead(days));
    }
  }
  await saved(page, 'note.edit', () => form.locator('button.save').click());
}

keelTest.describe('notes', () => {
  keelTest.describe.configure({ mode: 'serial' });

  keelTest('alice creates notes through the form', async ({ page, keel }) => {
    await keel.asUser();
    await page.goto(NOTE_LIST);
    const list = page.locator('keel-list[data-list="note.list"]');
    await expect(list.getByRole('heading', { name: 'No notes yet' })).toBeVisible();
    await list.locator('[data-action="create"]').click();
    await expect(page).toHaveURL(new RegExp(`${NOTE_EDIT}$`));
    await expect(page.locator('keel-page[data-page="main"]')).toBeVisible();
    await expect(page.locator('keel-page[data-page="owner"]')).toHaveCount(0);
    await expect(page.locator('keel-form[data-form="note.edit"]').getByRole('tab')).toHaveCount(0);
    for (const draft of NOTES) {
      await createNote(page, draft);
    }
    await page.goto(NOTE_LIST);
    await expect(rows(page)).toHaveCount(NOTES.length);
  });

  keelTest('the list searches, sorts, filters, selects and deletes', async ({ page, keel }) => {
    await keel.asUser();
    await page.goto(NOTE_LIST);
    await expect(rows(page)).toHaveCount(NOTES.length);

    const search = page.locator('keel-list input[type="search"]');
    await search.fill('Beta');
    await search.press('Enter');
    await expect(rows(page)).toHaveCount(1);
    await expect(titles(page)).toHaveText(['Beta']);
    await search.fill('');
    await search.press('Enter');
    await expect(rows(page)).toHaveCount(NOTES.length);

    const title = page.locator('[role="columnheader"][data-column="title"]');
    await title.getByRole('button').click();
    await expect(title).toHaveAttribute('aria-sort', 'ascending');
    await expect(titles(page)).toHaveText(['Alpha', 'Beta', 'Gamma']);
    await title.getByRole('button').click();
    await expect(title).toHaveAttribute('aria-sort', 'descending');
    await expect(titles(page)).toHaveText(['Gamma', 'Beta', 'Alpha']);

    const filter = await openFilter(page, 'kind');
    await filter.getByText(KIND_LABELS.todo, { exact: true }).click();
    await expect(filter.getByRole('checkbox', { name: KIND_LABELS.todo })).toBeChecked();
    await filter.locator('button[type="submit"]').click();
    await expect(rows(page)).toHaveCount(2);
    await expect(titles(page)).toHaveText(['Gamma', 'Beta']);

    for (const row of await rows(page).all()) {
      await row.locator('.cell_check label').click();
      await expect(row).toHaveAttribute('aria-selected', 'true');
    }
    const pill = page.locator('keel-list[data-list="note.list"] phx-toolbar');
    await expect(pill.locator('button[data-action="delete"]')).toBeEnabled();
    await pill.locator('button[data-action="delete"]').click();

    const confirm = page.getByRole('alertdialog');
    await expect(confirm).toContainText('Gamma');
    await expect(confirm).toContainText('Beta');
    const button = confirm.getByRole('button', { name: 'Delete' });
    await expect(button).toBeDisabled();
    await confirm.getByRole('textbox').fill('2');
    await expect(button).toBeEnabled();
    await button.click();
    await expect(confirm).toHaveCount(0);
    await expect(rows(page)).toHaveCount(0);

    const reopened = await openFilter(page, 'kind');
    await reopened.getByText(KIND_LABELS.todo, { exact: true }).click();
    await expect(reopened.getByRole('checkbox', { name: KIND_LABELS.todo })).not.toBeChecked();
    await reopened.locator('button[type="submit"]').click();
    await expect(titles(page)).toHaveText(['Alpha']);
  });

  keelTest('the form has the owner page for root alone', async ({ page, keel }) => {
    await keel.asAdmin();
    await page.goto(NOTE_EDIT);
    await expect(page.locator('keel-page[data-page="main"]')).toBeVisible();
    await expect(page.locator('keel-page[data-page="owner"]')).toHaveCount(1);
    await expect(field(page, 'Account').getByRole('combobox')).toBeVisible();
  });

  keelTest('a duplicate title is refused under the title', async ({ page, keel }) => {
    await keel.asUser();
    await page.goto(NOTE_EDIT);
    const form = page.locator('keel-form[data-form="note.edit"]');
    const title = field(form, 'Title');
    await title.getByRole('textbox').fill(NOTES[0].title);
    await form.locator('button.save').click();
    await expect(title.locator('phx-field-error')).toContainText(
      `A note titled ${NOTES[0].title} already exists`,
    );
  });

  keelTest('the import wizard refuses a long line and imports three', async ({ page, keel }) => {
    await keel.asUser();
    await openArea(areaLink(page, 'demo'));
    await page
      .locator('keel-layout phx-sidebar-item[data-func="note.list"]')
      .getByRole('link')
      .click();
    await expect(page).toHaveURL(new RegExp(`${NOTE_LIST}$`));
    await page.goto(NOTE_IMPORT);
    const wizard = page.locator('keel-wizard[data-wizard="note.import"]');
    await expect(wizard).toHaveAttribute('data-step', 'source');
    const lines = field(wizard, 'Lines').getByRole('textbox');
    await lines.fill('x'.repeat(MAX_LINE + 1));
    await wizard.locator('button.next').click();
    await expect(field(wizard, 'Lines').locator('phx-field-error')).toContainText(
      `Line 1 is longer than ${MAX_LINE} characters`,
    );
    await expect(wizard).toHaveAttribute('data-step', 'source');

    await lines.fill(IMPORTED.join('\n'));
    await wizard.locator('button.next').click();
    await expect(wizard).toHaveAttribute('data-step', 'options');
    await addTags(wizard, [IMPORTED_TAG]);
    await saved(page, 'note.import', () => wizard.locator('button.next').click());
    await expect(page).toHaveURL(new RegExp(`${NOTE_LIST}$`));
    await expect(rows(page)).toHaveCount(1 + IMPORTED.length);
  });

  keelTest(
    'two selected notes are edited as a group to kind todo with a due date',
    async ({ page, keel }) => {
      await keel.asUser();
      await page.goto(NOTE_LIST);
      await expect(rows(page)).toHaveCount(1 + IMPORTED.length);
      for (const title of IMPORTED.slice(0, 2)) {
        const row = rows(page).filter({
          has: page.locator(`[data-column="title"]`, { hasText: title }),
        });
        await row.locator('.cell_check label').click();
        await expect(row).toHaveAttribute('aria-selected', 'true');
      }
      const pill = page.locator('keel-list[data-list="note.list"] phx-toolbar');
      await expect(pill.locator('button[data-action="edit"]')).toBeEnabled();
      await pill.locator('button[data-action="edit"]').click();

      const modal = page.getByRole('dialog', { name: 'Edit 2 rows' });
      await expect(modal).toBeVisible();
      const form = modal.locator('keel-multi-form[data-count="2"]');
      await expect(form.locator('[data-multi]')).toHaveCount(3);
      const save = form.locator('button.save');
      await expect(save).toBeDisabled();
      await form.locator('[data-multi="kind"] phx-toggle .control').click();
      await expect(form.getByRole('switch', { name: 'Change: Kind' })).toBeChecked();
      await field(form, 'Kind').getByRole('combobox').click();
      await page.getByRole('option', { name: KIND_LABELS.todo, exact: true }).click();
      await form.locator('[data-multi="due"] phx-toggle .control').click();
      await expect(form.getByRole('switch', { name: 'Change: Due' })).toBeChecked();
      const due = field(form, 'Due').getByRole('textbox');
      await due.fill(dueAhead());
      await due.press('Tab');
      await expect(due).toHaveValue(dueAhead());
      await saved(page, 'note.edit', () => save.click());
      await expect(modal).toHaveCount(0);
      await expect(page.locator('phx-toast')).toContainText('2 rows updated');

      for (const title of IMPORTED.slice(0, 2)) {
        const row = rows(page).filter({
          has: page.locator(`[data-column="title"]`, { hasText: title }),
        });
        await expect(row.locator('[data-column="kind"]')).toHaveText(KIND_LABELS.todo);
        await expect(row.locator('[data-column="due"]')).not.toBeEmpty();
      }
      const untouched = rows(page).filter({
        has: page.locator(`[data-column="title"]`, { hasText: IMPORTED[2] }),
      });
      await expect(untouched.locator('[data-column="kind"]')).toHaveText(KIND_LABELS.memo);
    },
  );

  keelTest(
    'the export button downloads a csv whose header row names the visible columns',
    async ({ page, keel }) => {
      await keel.asUser();
      await page.goto(NOTE_LIST);
      await expect(rows(page)).toHaveCount(1 + IMPORTED.length);
      const list = page.locator('keel-list[data-list="note.list"]');
      await list.locator('phx-page-header .actions > button').click();
      const menu = page.getByRole('menu');
      await expect(menu.getByRole('menuitem')).toHaveText(['CSV', 'JSON', 'Refresh', 'Copy link']);
      const pending = page.waitForEvent('download');
      await menu.getByRole('menuitem', { name: 'CSV' }).click();
      const download = await pending;
      expect(download.suggestedFilename()).toMatch(/\.csv$/);
      const stream = await download.createReadStream();
      const chunks: Buffer[] = [];
      for await (const chunk of stream) {
        chunks.push(Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk));
      }
      const [header, ...lines] = Buffer.concat(chunks).toString('utf8').trim().split(/\r?\n/);
      expect(header).toBe('Title,Kind,Tags,Due,Updated');
      expect(lines).toHaveLength(1 + IMPORTED.length);
    },
  );

  keelTest('the tag cloud shows the tags of the notes', async ({ page, keel }) => {
    await keel.asUser();
    await page.goto(TAG_LIST);
    const cloud = page.locator('demo-note-tag-cloud[data-cloud="note.tag.list"]');
    await expect(cloud).toHaveAttribute('data-phase', 'loaded');
    const tags = cloud.locator('.tag');
    await expect(tags).toHaveCount(NOTES[0].tags.length + 1);
    for (const tag of NOTES[0].tags) {
      await expect(cloud.locator(`[data-tag="${tag}"]`)).toHaveAttribute('data-count', '1');
    }
    await expect(cloud.locator(`[data-tag="${IMPORTED_TAG}"]`)).toHaveAttribute(
      'data-count',
      String(IMPORTED.length),
    );
    await cloud.locator(`[data-tag="${IMPORTED_TAG}"]`).click();
    await expect(page).toHaveURL(new RegExp(`${NOTE_LIST}\\?search=${IMPORTED_TAG}$`));
  });

  keelTest(
    'selected notes are handed to the digest form and the selection is empty after it',
    async ({ page, keel }) => {
      await keel.asUser();
      await page.goto(NOTE_LIST);
      await expect(rows(page)).toHaveCount(1 + IMPORTED.length);
      const list = page.locator('keel-list[data-list="note.list"]');
      const digest = list.locator('phx-toolbar button[data-action="digest"]');
      await expect(list.locator('phx-toolbar button[data-action="tags"]')).toHaveText(/Tags\s*3/);
      await expect(digest).toBeDisabled();
      for (const title of IMPORTED.slice(0, 2)) {
        const row = rows(page).filter({
          has: page.locator(`[data-column="title"]`, { hasText: title }),
        });
        await row.locator('.cell_check label').click();
        await expect(row).toHaveAttribute('aria-selected', 'true');
      }
      await expect(digest).toHaveText('Digest 2');
      await digest.click();
      await expect(page).toHaveURL(/\/f\/note\.digest\?/);

      const form = page.locator('keel-form[data-form="note.digest"]');
      const notes = field(form, 'Notes');
      await expect(notes.locator('phx-chip')).toHaveCount(2);
      await expect(notes.getByRole('button')).toHaveCount(0);
      await field(form, 'Title').getByRole('textbox').fill('Digest of two');
      await saved(page, 'note.digest', () => form.locator('button.save').click());

      await expect(page).toHaveURL(new RegExp(`${NOTE_LIST}$`));
      await expect(rows(page)).toHaveCount(2 + IMPORTED.length);
      await expect(list.locator('.body .cell_check input:checked')).toHaveCount(0);
      await expect(digest).toBeDisabled();
    },
  );
});
