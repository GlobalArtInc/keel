import { isNarrow, panelWidth, parseShare } from './width';

describe('the width of the panel', () => {
  it('takes 53% of the area by default, from 560 to 880', () => {
    expect(panelWidth(1180, null)).toBe(625);
    expect(panelWidth(1010, null)).toBe(560);
    expect(panelWidth(1920, null)).toBe(880);
  });

  it('keeps a chosen share between 480 and what leaves 440 of the list', () => {
    expect(panelWidth(1200, 0.5)).toBe(600);
    expect(panelWidth(1200, 0.1)).toBe(480);
    expect(panelWidth(1200, 0.9)).toBe(760);
  });

  it('reads anything but a share between nothing and all as no choice', () => {
    expect(parseShare('{"share":0.4}')).toBe(0.4);
    const spoiled = [
      null,
      '',
      'nonsense',
      '0.4',
      '[0.4]',
      '{}',
      '{"share":"0.4"}',
      '{"share":0}',
      '{"share":1}',
      '{"share":-0.4}',
    ];
    for (const text of spoiled) {
      expect(parseShare(text)).toBeNull();
    }
  });

  it('is narrow below 1010 of a measured area', () => {
    expect(isNarrow(1009)).toBe(true);
    expect(isNarrow(1010)).toBe(false);
    expect(isNarrow(0)).toBe(false);
  });
});
