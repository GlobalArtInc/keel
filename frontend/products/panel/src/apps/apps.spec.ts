import {
  KEYS,
  certificateView,
  limitOf,
  listStep,
  mebibytes,
  sizeText,
  stepsOf,
  type Wording,
} from './apps';
import { APP_OFFERS } from './apps.fixtures';

const words: Wording = {
  t: (key, params) => `${key} ${String(params?.['size'])}`,
  lang: () => 'en',
};

describe('what the screens of the applications say', () => {
  it('opens the website only with an issued certificate', () => {
    expect(certificateView({ state: 'issued' }).opens).toBe(true);
    for (const state of ['pending', 'failed', 'none', 'anything']) {
      expect(certificateView({ state }).opens).toBe(false);
    }
    expect(certificateView(null).kind).toBe('unknown');
    expect(certificateView({ state: 'failed', note: 'why' }).notice?.reason).toBe('why');
    expect(certificateView({ state: 'pending', note: 'why' }).notice?.reason).toBeNull();
  });

  it('marks the steps before the stage as done and the stage as running or failed', () => {
    const marks = (stage: 'prepare' | 'done', state: 'installing' | 'failed' | 'running') =>
      stepsOf({ app: 'wordpress', stage, state }).map((step) => step.mark);
    expect(marks('prepare', 'installing')).toEqual(['done', 'done', 'now', 'wait', 'wait', 'wait']);
    expect(marks('prepare', 'failed')[2]).toBe('failed');
    expect(marks('done', 'running')).toEqual(['done', 'done', 'done', 'done', 'done', 'wait']);
    expect(stepsOf({ app: 'gitea', stage: 'check', state: 'installing' })[1].key).toBe(
      'hosting.app.step.download_plain',
    );
    expect(listStep('setup')).toBe('2–3');
    expect(listStep('anything')).toBeNull();
  });

  it('sums the memory of the services and names it in GiB from 900 MiB', () => {
    expect(limitOf(APP_OFFERS[0].limits)).toBe(1280);
    expect(sizeText(words, 899)).toBe(`${KEYS.mib} 899`);
    expect(sizeText(words, 1280)).toBe(`${KEYS.gib} 1.3`);
    expect(mebibytes(1024 * 1024 * 3)).toBe(3);
  });
});
