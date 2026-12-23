import { providerLabels, providerLogos } from './providers.jsx';
import { appPath } from './app-path.js';
import { Modal } from './panels.jsx';

export function SignInDialog({ close, continueAsGuest, providers, developmentLogin, startSignIn, hasLocalData }) {
  const configured = providers.filter(provider => Object.hasOwn(providerLabels, provider));
  return <Modal title="Sign in to YouDo" close={close}>
    {(configured.length > 0 || developmentLogin) && <p>{hasLocalData
      ? 'Your lists and tasks from this browser will be added to your account.'
      : 'Sign in to save your lists to your account and use them on other devices.'}</p>}
    <div className="form-stack sign-in-options">
      {configured.length > 1 && <p>Already use YouDo? Sign in as usual, then connect another provider in Data settings.</p>}
      {configured.map((provider, index) => {
        const Logo = providerLogos[provider];
        return <a className="button secondary provider-sign-in" key={provider}
          href={appPath('/auth/' + provider + '/start')} onClick={startSignIn} data-initial-focus={index === 0 ? '' : undefined}>
          <Logo />Sign in with {providerLabels[provider]}
        </a>;
      })}
      {import.meta.env.DEV && developmentLogin && <form method="post" action={appPath('/auth/development')} onSubmit={startSignIn}>
        <button className="button secondary" data-initial-focus={configured.length === 0 ? '' : undefined}>
          Sign in as developer
        </button>
      </form>}
      {configured.length === 0 && !developmentLogin && <p>Sign-in is unavailable on this server.</p>}
      <div className="guest-choice">
        <p id="guest-storage">If you continue without signing in, your lists and tasks will be stored only in this browser. Clearing site data will remove them.</p>
        <button className="button secondary" type="button" onClick={continueAsGuest} aria-describedby="guest-storage">
          Continue without signing in
        </button>
      </div>
    </div>
  </Modal>;
}
