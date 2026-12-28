import { Component, computed } from '@angular/core';
import { TestBed } from '@angular/core/testing';
import { provideRouter, Router } from '@angular/router';
import { arrivalOf } from './arrival';
import { passedFacts } from './facts';

@Component({ template: '' })
class Blank {}

describe('what a navigation passed to a screen', () => {
  it('is read once and does not follow the navigations after it', async () => {
    TestBed.configureTestingModule({
      providers: [provideRouter([{ path: '**', component: Blank }])],
    });
    const router = TestBed.inject(Router);
    let reads = 0;
    const read = computed(() => {
      reads += 1;
      return [passedFacts(router, 'screen'), arrivalOf(router, false)];
    });
    await router.navigateByUrl('/one');
    read();
    await router.navigateByUrl('/two');
    read();
    expect(reads).toBe(1);
  });
});
