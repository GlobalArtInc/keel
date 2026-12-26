import { KeelAside } from '@globalart/keel/renderer';
import { applicationConfig, componentWrapperDecorator } from '@storybook/angular';
import { FakeAside } from './beside.fixtures';

const PLACE = 'width: 640px; padding: 1rem; background: var(--phx-surface)';

export const BESIDE = [
  applicationConfig({ providers: [{ provide: KeelAside, useClass: FakeAside }] }),
  componentWrapperDecorator((story) => `<div style="${PLACE}">${story}</div>`),
];
