import type { Config } from 'jest';

const config: Config = {
  maxWorkers: process.env['CI'] ? 2 : '50%',
  testTimeout: process.env['CI'] ? 30000 : 5000,
  workerIdleMemoryLimit: '1GB',
  projects: [
    '<rootDir>/libs/keel/jest.config.ts',
    '<rootDir>/products/containers/jest.config.ts',
    '<rootDir>/products/demo/jest.config.ts',
    '<rootDir>/products/dns/jest.config.ts',
    '<rootDir>/products/guard/jest.config.ts',
    '<rootDir>/products/kube/jest.config.ts',
    '<rootDir>/products/panel/jest.config.ts',
    '<rootDir>/products/vm/jest.config.ts',
    '<rootDir>/apps/shell/jest.config.ts',
  ],
};

export default config;
