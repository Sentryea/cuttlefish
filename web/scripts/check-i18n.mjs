import { readFile, readdir } from 'node:fs/promises'
import { fileURLToPath } from 'node:url'
import ts from 'typescript'

const root = new URL('../src/', import.meta.url)
async function catalog(file, name) {
  const source = await readFile(new URL(file, root), 'utf8')
  const { outputText } = ts.transpileModule(source, { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext } })
  return (await import('data:text/javascript;base64,' + Buffer.from(outputText).toString('base64')))[name]
}
const en = await catalog('locales/en.ts', 'en')
const errors = await catalog('locales/errors.ts', 'errors')
const problems = []
const placeholders = value => [...value.matchAll(/\{\w*\}/g)].map(match => match[0]).sort().join(',')
for (const [key, entry] of Object.entries({ ...en, ...errors })) {
  for (const value of typeof entry === 'string' ? [entry] : [entry.one, entry.other]) {
    if (!value.trim()) problems.push(`Empty translation: ${key}`)
    if (placeholders(key) !== placeholders(value)) problems.push(`Placeholder mismatch: ${key}`)
  }
}
let references = 0
for (const entry of await readdir(root)) {
  if (!/\.(ts|tsx)$/.test(entry)) continue
  const file = new URL(entry, root)
  const source = await readFile(file, 'utf8')
  const tree = ts.createSourceFile(entry, source, ts.ScriptTarget.Latest, true)
  const translators = new Set()
  for (const statement of tree.statements) {
    if (!ts.isImportDeclaration(statement) || statement.moduleSpecifier.text !== './i18n') continue
    for (const binding of statement.importClause?.namedBindings?.elements ?? []) {
      if ((binding.propertyName ?? binding.name).text === 't') translators.add(binding.name.text)
    }
  }
  function visit(node) {
    if (ts.isCallExpression(node) && ts.isIdentifier(node.expression) && translators.has(node.expression.text)) {
      const key = node.arguments[0]
      if (key && ts.isStringLiteralLike(key)) {
        references++
        if (!Object.hasOwn(en, key.text)) {
          const line = tree.getLineAndCharacterOfPosition(node.getStart(tree)).line + 1
          problems.push(`${fileURLToPath(file)}:${line}: Missing translation: ${key.text}`)
        }
      }
    }
    ts.forEachChild(node, visit)
  }
  visit(tree)
}
if (problems.length) { console.error(problems.join('\n')); process.exitCode = 1 }
else console.log(`i18n: ${references} static references, ${Object.keys(en).length} UI messages and ${Object.keys(errors).length} engine messages checked.`)
