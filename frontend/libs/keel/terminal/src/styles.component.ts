import { ChangeDetectionStrategy, Component, ViewEncapsulation } from '@angular/core';

@Component({
  selector: 'keel-terminal-styles',
  template: '',
  styleUrl: '../../../../node_modules/@xterm/xterm/css/xterm.css',
  encapsulation: ViewEncapsulation.None,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class KeelTerminalStylesComponent {}
