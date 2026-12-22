// Runs only inside the networkless SDK. The npm package and Node executable
// come from verified inputs, never from the project's node_modules.
'use strict'
const fs = require('node:fs')
const path = require('node:path')
const {execFileSync} = require('node:child_process')
const {pipeline} = require('node:stream/promises')
const npm = process.argv[2]
const cache = '/work/npm-cache'
const node = process.execPath
const read = file => JSON.parse(fs.readFileSync(file, 'utf8'))
const exists = file => fs.existsSync(file)
const run = (args, opts = {}) => execFileSync(node, args, {stdio: 'inherit', ...opts})

async function install() {
    const catalog = '/work/catalog-lock.json'
    const bundled = ['npm-shrinkwrap.json', 'package-lock.json'].find(exists)
    const lock = exists(catalog) ? catalog : bundled
    if (lock) {
        const project = read('package.json')
        const root = read(lock).packages['']
        for (const field of ['dependencies', 'optionalDependencies']) {
            for (const [name, spec] of Object.entries(project[field] || {})) {
                if (field === 'dependencies' && project.optionalDependencies?.[name]) continue
                if (root[field]?.[name] !== spec) {
                    throw Error(lock + ' is out of sync with package.json for ' + name + '. Regenerate the lockfile.')
                }
            }
        }
        const cacache = require(path.join(npm, 'node_modules/cacache'))
        for (const [file, integrity] of read('/work/inputs.json')) {
            await pipeline(fs.createReadStream('/work/' + file),
                cacache.put.stream(cache + '/_cacache', file, {
                    algorithms: [integrity.split('-')[0]], integrity
                }))
        }
        const args = [npm + '/bin/npm-cli.js', 'ci', '--offline', '--ignore-scripts',
            '--omit=dev', '--no-fund', '--no-audit', '--no-update-notifier',
            '--cache', cache, '--no-bin-links']
        if (lock === catalog) {
            // Published CLIs can retain monorepo workspaces and devDependencies.
            // Install just the locked production manifest in a clean directory.
            const equal = require('node:util').isDeepStrictEqual
            if (bundled || ['name', 'version', 'dependencies', 'optionalDependencies'].some(
                field => !equal(root[field], project[field]))) {
                throw Error('catalog npm lock does not match this release')
            }
            const cwd = '/work/production'
            fs.mkdirSync(cwd)
            fs.writeFileSync(cwd + '/package.json', JSON.stringify(root))
            fs.copyFileSync(lock, cwd + '/package-lock.json')
            // Match lock generation. ESLint plugins have a peer on ESLint itself.
            run([...args, '--legacy-peer-deps'], {cwd})
            fs.renameSync(cwd + '/node_modules', 'node_modules')
        } else run(args)
        fs.rmSync('node_modules/.package-lock.json', {force: true})
    }

    // Never ship precompiled addons from the project or registry.
    function discardPrebuilds(dir, builds = false) {
        if (exists(path.join(dir, 'package.json'))) builds = exists(path.join(dir, 'binding.gyp'))
        for (const file of fs.readdirSync(dir, {withFileTypes: true})) {
            const full = path.join(dir, file.name)
            if (file.isDirectory()) discardPrebuilds(full, builds)
            else if (file.name.endsWith('.node')) {
                if (!builds) throw Error('prebuilt addon without binding.gyp: ' + full)
                fs.unlinkSync(full)
            }
        }
    }
    discardPrebuilds('.')

    // Only build actual package roots. Never search arbitrary test fixtures.
    const addons = []
    function visit(dir) {
        if (!fs.lstatSync(dir).isDirectory()) return
        const file = path.join(dir, 'package.json')
        if (!exists(file)) return
        const modules = path.join(dir, 'node_modules')
        if (exists(modules) && fs.lstatSync(modules).isDirectory()) {
            for (const name of fs.readdirSync(modules).sort()) {
                if (name.startsWith('.')) continue
                const pkg = path.join(modules, name)
                if (name.startsWith('@') && fs.lstatSync(pkg).isDirectory()) {
                    for (const sub of fs.readdirSync(pkg).sort()) visit(path.join(pkg, sub))
                } else visit(pkg)
            }
        }
        if (exists(path.join(dir, 'binding.gyp')) && read(file).gypfile !== false) addons.push(dir)
    }
    visit('.')
    if (addons.length) fs.writeFileSync('/work/addons.json', JSON.stringify(addons))
}

// The static executable has no dynamic export table. Resolve Node-API imports
// at link time against the exact non-PIE binary that travels with this CLI.
function compile() {
    const symbols = execFileSync('nm', ['-g', '--defined-only', node], {
        encoding: 'utf8', maxBuffer: 64 * 1024 * 1024
    })
    const header = execFileSync('readelf', ['-h', node], {encoding: 'utf8'})
    if (!/Type:\s+EXEC/.test(header)) throw Error('addons require a fixed-address static Node runtime')
    const definitions = []
    for (const [, address, name] of symbols.matchAll(/^([0-9a-f]+) [TW] ((?:napi_|node_api_|uv_)\w+)$/gm)) {
        definitions.push('PROVIDE(' + name + ' = 0x' + address + ');')
    }
    if (!definitions.length) throw Error('missing Node-API symbols in runtime')
    fs.writeFileSync('/work/node.ld', 'SECTIONS {\n' + definitions.join('\n') + '\n} INSERT AFTER .text;\n')
    for (const cwd of read('/work/addons.json')) {
        run([npm + '/node_modules/node-gyp/bin/node-gyp.js', 'rebuild',
            '--nodedir=/work/headers', '--python=/usr/bin/python3', '-j', '4'], {
            cwd, env: {...process.env, CC: 'gcc', CXX: 'g++', LDFLAGS: '-nostdlib -Wl,--no-undefined,-T,/work/node.ld'}
        })
        const build = path.join(cwd, 'build')
        const release = path.join(build, 'Release')
        const binaries = fs.readdirSync(release).filter(name => name.endsWith('.node'))
        if (!binaries.length) throw Error('binding.gyp produced no Release addon in ' + cwd)
        for (const name of binaries) {
            const file = path.join(release, name)
            const elf = execFileSync('readelf', ['-d', file], {encoding: 'utf8'})
            if (elf.includes('(NEEDED)')) throw Error('addon requires shared libraries: ' + file)
            fs.renameSync(file, path.join('/work', name))
        }
        fs.rmSync(build, {recursive: true})
        fs.mkdirSync(release, {recursive: true})
        for (const name of binaries) fs.renameSync(path.join('/work', name), path.join(release, name))
    }
}

async function main() {
    if (process.argv[3] === 'compile') compile()
    else await install()
}
main().catch(error => { console.error(error.message); process.exitCode = 1 })
