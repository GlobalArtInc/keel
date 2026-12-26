export const VOLUME_ROWS = [
  { id: 'v1', name: 'magazine-content' },
  { id: 'v2', name: 'shop-uploads' },
];

export const VOLUME_PAGE = { data: VOLUME_ROWS, total: VOLUME_ROWS.length };

export const NETWORK_CHOICES = {
  data: [
    { value: '01J0000000000000000000000A', label: 'backend' },
    { value: '01J0000000000000000000000B', label: 'shop' },
  ],
  more: false,
};

export const FORBIDDEN = { code: 'forbidden', key: 'keel.error.forbidden' } as const;

export const ACCEPTED = {
  task: { id: 't1' },
  operation: 'o1',
  name: 'magazine',
  server: 'app-1',
};
