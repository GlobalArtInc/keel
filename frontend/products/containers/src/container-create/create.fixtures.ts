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

export const ONE_SERVER = { server: null, severalServers: false };

export const SEVERAL_SERVERS = { server: 'S1', severalServers: true };

export const SERVER_CHOICES = {
  data: [
    { value: 'S1', label: 'This server' },
    { value: 'S2', label: 'app-1' },
  ],
  more: false,
};

export const FAR_NETWORK_CHOICES = {
  data: [{ value: '01J0000000000000000000000C', label: 'edge' }],
  more: false,
};

export const FORBIDDEN = { code: 'forbidden', key: 'keel.error.forbidden' } as const;

export const ACCEPTED = {
  task: { id: 't1' },
  operation: 'o1',
  name: 'magazine',
  server: 'app-1',
};
