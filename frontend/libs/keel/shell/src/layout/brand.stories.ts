import type { Meta, StoryObj } from '@storybook/angular';
import { expect } from 'storybook/test';
import { KeelBrandComponent } from './brand.component';
import type { BrandView } from './sidebar';

const MARKED: BrandView = {
  name: 'KeelPanel',
  logo: '/brand/logo.svg',
  mark: '/brand/mark.svg',
  initial: 'K',
};
const PICTURED: BrandView = { ...MARKED, mark: null };
const NAMED: BrandView = { ...PICTURED, logo: null };

const meta: Meta<KeelBrandComponent> = {
  title: 'Shell/Brand',
  component: KeelBrandComponent,
  args: { brand: MARKED, size: 'menu' },
  play: async ({ args, canvasElement }) => {
    const host = canvasElement.querySelector('keel-brand');
    await expect(host).toHaveAttribute('data-size', args.size);
    await expect(host?.querySelector('.sign') !== null).toBe(args.brand.mark !== null);
    await expect(host?.querySelector('img') !== null).toBe(
      args.brand.mark === null && args.brand.logo !== null,
    );
  },
};

export default meta;
type Story = StoryObj<KeelBrandComponent>;

export const MenuMark: Story = {};

export const PageMark: Story = { args: { size: 'page' } };

export const MenuPicture: Story = { args: { brand: PICTURED } };

export const PagePicture: Story = { args: { brand: PICTURED, size: 'page' } };

export const MenuText: Story = { args: { brand: NAMED } };

export const PageText: Story = { args: { brand: NAMED, size: 'page' } };
