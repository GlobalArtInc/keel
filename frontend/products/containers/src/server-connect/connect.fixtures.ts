const CA = 'sha256:5b1f0c9ad2e7438c9f61b0a4d8e2c7139ab5f4e06d8c1b72a39e5d04f6c8b1a7';

export const SERVER_FINGERPRINT =
  '9d402f6ac1b87e3504ab93dc5a71e8f2b36c0d9e14f7a28859c1e6740bd2a3f8';

export const SERVER_FINGERPRINT_SHOWN = '9d40 2f6a c1b8 7e35 04ab 93dc 5a71 e8f2';

const EXPIRES_AT = '2099-12-26T18:05:00Z';

export const INVITATION = {
  id: 'S3',
  node: '01J0000000000000000000000D',
  key: 'KN-DEMO-0000-DEMO-0000',
  command: `curl -fsSL https://dl.globalart.hu/keel/install.sh | bash -s -- --node --product containers --version 0.8.0 --panel panel.example.com:1501 --ca ${CA}`,
  expiresAt: EXPIRES_AT,
};

export const WAITING_CARD = {
  approvedAt: null,
  request: {
    fingerprint: null,
    fingerprintShown: null,
    server: null,
    address: null,
    expiresAt: EXPIRES_AT,
  },
};

export const ANSWERED_CARD = {
  approvedAt: null,
  waits: true,
  request: {
    fingerprint: SERVER_FINGERPRINT,
    fingerprintShown: SERVER_FINGERPRINT_SHOWN,
    server: { name: 'build-1', os: 'Debian GNU/Linux 13', version: '0.8.0', arch: 'x86_64' },
    address: '198.51.100.23',
    expiresAt: EXPIRES_AT,
  },
};

export const LAPSED_CARD = { approvedAt: null, request: null };
