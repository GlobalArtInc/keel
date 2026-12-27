import { inject, makeEnvironmentProviders, type EnvironmentProviders } from '@angular/core';
import {
  ROUTES,
  RouteReuseStrategy,
  provideRouter,
  withComponentInputBinding,
  withRouterConfig,
  type RouterFeatures,
  type Routes,
} from '@angular/router';
import { injectKeelWidgets, provideKeelWidgets } from '@globalart/keel/forms';
import { KeelScreenComponent, SCREEN_PATH } from '@globalart/keel/renderer';
import {
  CALLBACK_PATH,
  KeelStartup,
  LOGIN_PATH,
  LOGOUT_PATH,
  RESET_PATH,
  SETUP_PATH,
  VERIFY_PATH,
  keelArrival,
  keelGuard,
  keelHome,
  keelLogout,
  keelReady,
} from './guard';
import { KeelHomeComponent } from './home/home.component';
import { KeelCallbackComponent } from './login/callback.component';
import { KeelLoginComponent } from './login/login.component';
import { KeelResetComponent } from './login/reset.component';
import { KeelSetupComponent } from './login/setup.component';
import { KeelVerifyComponent } from './login/verify.component';
import { KeelNotFoundComponent } from './not-found';
import { KeelProducts } from './products';
import { KeelLayoutComponent } from './layout/layout.component';
import { provideKeelShellViews } from './views';
import { keelEnterScreen, keelLeaveScreen } from './workspace/guards';
import { KeelRouteReuse } from './workspace/reuse';

export const FUNC_PARAM = 'func';

export function screenRoutes(providers: readonly EnvironmentProviders[]): Routes {
  return [
    {
      path: `:${FUNC_PARAM}`,
      component: KeelScreenComponent,
      providers: [...providers],
      canActivate: [keelEnterScreen],
      canDeactivate: [keelLeaveScreen],
      runGuardsAndResolvers: 'always',
    },
  ];
}

export function keelRoutes(): Routes {
  const startup = inject(KeelStartup);
  const products = inject(KeelProducts);
  const widgets = provideKeelWidgets(injectKeelWidgets());
  const views = provideKeelShellViews();
  return [
    { path: LOGIN_PATH, component: KeelLoginComponent, canActivate: [keelReady] },
    { path: SETUP_PATH, component: KeelSetupComponent, canActivate: [keelReady] },
    { path: RESET_PATH, component: KeelResetComponent, canActivate: [keelReady] },
    { path: VERIFY_PATH, component: KeelVerifyComponent, canActivate: [keelReady] },
    {
      path: CALLBACK_PATH,
      component: KeelCallbackComponent,
      canActivate: [keelArrival, keelReady],
    },
    { path: LOGOUT_PATH, canActivate: [keelLogout], children: [] },
    {
      path: '',
      component: KeelLayoutComponent,
      canActivate: [keelGuard],
      children: [
        {
          path: '',
          pathMatch: 'full',
          component: KeelHomeComponent,
          canActivate: [keelHome],
          providers: [widgets, views],
        },
        {
          path: SCREEN_PATH,
          canMatch: [keelReady],
          loadChildren: () =>
            startup
              .ready()
              .then((boot) => products.load(boot))
              .then((loaded) => screenRoutes([widgets, views, ...loaded])),
        },
        { path: '**', component: KeelNotFoundComponent },
      ],
    },
  ];
}

export function keelRouterFeatures(): RouterFeatures[] {
  return [
    withComponentInputBinding(),
    withRouterConfig({ canceledNavigationResolution: 'computed' }),
  ];
}

export function provideKeelRouter(): EnvironmentProviders {
  return makeEnvironmentProviders([
    provideRouter([], ...keelRouterFeatures()),
    { provide: ROUTES, multi: true, useFactory: keelRoutes },
    { provide: RouteReuseStrategy, useClass: KeelRouteReuse },
  ]);
}
