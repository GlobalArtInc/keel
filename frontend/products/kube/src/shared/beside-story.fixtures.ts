import { KeelAside } from '@globalart/keel/renderer';
import { applicationConfig, componentWrapperDecorator } from '@storybook/angular';
import { FakeAside } from './beside.fixtures';

export const BESIDE = [
  applicationConfig({ providers: [{ provide: KeelAside, useClass: FakeAside }] }),
  componentWrapperDecorator((story) => `<div style="width: 640px">${story}</div>`),
];
