const esbuild = require('esbuild')

esbuild
  .build({
    entryPoints: ['node_modules/live2d-renderer/build/live2dcubism.js'],
    bundle: true,
    format: 'iife',
    globalName: 'Live2DRenderer',
    outfile: 'vendor/live2d-renderer.bundle.js',
    platform: 'browser',
    alias: { path: require('path').join(__dirname, 'stubs', 'path.js') },
    define: { 'process.env.NODE_ENV': '"production"' },
    logLevel: 'info',
  })
  .then(() => {
    console.log('BUNDLED_OK')
  })
  .catch((e) => {
    console.error('BUNDLE_ERR', e && e.message)
    process.exit(1)
  })
