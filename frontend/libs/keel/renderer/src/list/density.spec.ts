import { TestBed } from '@angular/core/testing';
import { DENSITY_STORAGE_KEY, KeelTableDensity } from './density';

describe('the height of the rows', () => {
  afterEach(() => {
    localStorage.removeItem(DENSITY_STORAGE_KEY);
    TestBed.resetTestingModule();
  });

  it('is kept in the browser', () => {
    TestBed.inject(KeelTableDensity).set('compact');
    TestBed.resetTestingModule();
    expect(TestBed.inject(KeelTableDensity).value()).toBe('compact');
  });

  it('is the default one for a value the browser holds by mistake', () => {
    localStorage.setItem(DENSITY_STORAGE_KEY, 'huge');
    expect(TestBed.inject(KeelTableDensity).value()).toBe('default');
  });
});
