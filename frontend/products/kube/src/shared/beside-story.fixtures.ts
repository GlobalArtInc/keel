import { KeelAside } from '@globalart/keel/renderer';
import { applicationConfig, componentWrapperDecorator } from '@storybook/angular';
import { FakeAside } from './beside.fixtures';

function beside(width: string) {
  const place = `width: ${width}; padding: 1rem; background: var(--phx-surface)`;
  return [
    applicationConfig({ providers: [{ provide: KeelAside, useClass: FakeAside }] }),
    componentWrapperDecorator((story) => `<div style="${place}">${story}</div>`),
  ];
}

export const BESIDE = beside('640px');
export const BESIDE_WIDE = beside('1348px');
