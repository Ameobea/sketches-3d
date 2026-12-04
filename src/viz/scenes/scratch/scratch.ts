import type * as THREE from 'three';

import type { Viz } from 'src/viz';
import type { VizConfig } from 'src/viz/conf';
import { configureDefaultPostprocessingPipeline } from 'src/viz/postprocessing/defaultPostprocessing';
import type { SceneConfig } from '..';

export const processLoadedScene = (viz: Viz, _loadedWorld: THREE.Group, vizConf: VizConfig): SceneConfig => {
  configureDefaultPostprocessingPipeline({
    viz,
    quality: vizConf.graphics.quality,
    emissiveBypass: true,
    emissiveBloom: { intensity: 2.85, luminanceThreshold: 0, radius: 0.4 },
  });

  return {
    spawnLocation: 'spawn',
    locations: { spawn: { pos: [-24, 40, -18], rot: [-0.3, -2.2, 0] } },
    viewMode: { type: 'firstPerson' },
    gravity: 40,
    player: {
      moveSpeed: { onGround: 14, inAir: 16 },
      colliderSize: { height: 2.2, radius: 0.6 },
      jumpVelocity: 18,
      oobYThreshold: -40,
      dashConfig: { enable: true, useExternalVelocity: true },
    },
    legacyLights: false,
  };
};
