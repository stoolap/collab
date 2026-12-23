// Capture the Projects list and a fixture project in the real trial window.
import {find, js, native, open, openProject, run, seed, shot, until} from './lib.mjs';

await run(async () => {
  const alpha = seed('Alpha');
  await open();
  await until('the Projects list', () => js('front', `!!document.getElementById('open-address')`).then(value => value === '1'));
  for (const theme of ['light', 'dark']) {
    await native('theme', theme);
    await shot(`projects-${theme}`);
  }
  await openProject(alpha);
  await until('the composer', () => js('front', find('.cb-ime')).then(value => value === '1'));
  for (const theme of ['light', 'dark']) {
    await native('theme', theme);
    await shot(`project-${theme}`);
  }
});
