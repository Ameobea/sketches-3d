import { GEOSCRIPT_EAGER_DEPS_META, prespawnGeoscriptWorker } from 'src/geoscript/prespawnWorker';

export const init = () => {
  prespawnGeoscriptWorker();
  if (document.querySelector(`meta[name="${GEOSCRIPT_EAGER_DEPS_META}"]`)) {
    void import('src/viz/conf').then(c => c.prefetchInitialVizConfig());
  }
};
