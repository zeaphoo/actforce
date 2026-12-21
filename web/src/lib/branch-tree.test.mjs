import test from 'node:test'
import assert from 'node:assert/strict'

import {
  buildBranchNavigator,
  collectBranchTips,
  findEntryPath,
  forkedSessionTitle,
} from './branch-tree.js'

const branchedTree = [
  {
    entry: { id: 'u1', type: 'message', message: { role: 'user' } },
    branch_preview: { role: 'user', text: 'first question' },
    children: [
      {
        entry: { id: 'a1', type: 'message', message: { role: 'assistant' } },
        compressed_entry_ids: ['c1'],
        branch_preview: { role: 'assistant', text: 'first answer' },
        children: [],
      },
      {
        entry: { id: 'a2', type: 'message', message: { role: 'assistant' } },
        branch_preview: { role: 'assistant', text: 'alternative answer' },
        children: [],
      },
    ],
  },
]

test('buildBranchNavigator lists tips and marks active leaf', () => {
  const nav = buildBranchNavigator(branchedTree, 'a1')
  assert.equal(nav.hasBranches, true)
  assert.equal(nav.leafCount, 2)
  assert.equal(nav.current.id, 'a1')
  assert.equal(nav.current.active, true)
  assert.deepEqual(nav.branches.map((item) => item.id), ['a1', 'a2'])
  assert.equal(nav.branches[0].preview, 'first answer')
  assert.equal(nav.branches[1].preview, 'alternative answer')
  assert.equal(nav.branches[0].active, true)
  assert.equal(nav.branches[1].active, false)

  const activeA2 = buildBranchNavigator(branchedTree, 'a2')
  assert.equal(activeA2.current.id, 'a2')
  assert.deepEqual(activeA2.branches.map((item) => item.id), ['a2', 'a1'])
})

test('buildBranchNavigator hides linear sessions and handles compressed leaves', () => {
  const linear = [
    {
      entry: { id: 'u1', type: 'message', message: { role: 'user' } },
      branch_preview: { role: 'user', text: 'hello' },
      children: [
        {
          entry: { id: 'a1', type: 'message', message: { role: 'assistant' } },
          children: [],
        },
      ],
    },
  ]
  assert.equal(buildBranchNavigator(linear, 'a1').hasBranches, false)

  // Active leaf pointing at a compressed intermediate still surfaces both tips.
  const nav = buildBranchNavigator(branchedTree, 'c1')
  assert.equal(nav.hasBranches, true)
  assert.equal(nav.current.id, 'c1')
  assert.deepEqual(nav.current.pathIds, ['u1', 'c1'])

  const tips = collectBranchTips(branchedTree)
  assert.equal(tips.forkPoints, 1)
  assert.deepEqual(tips.tips.map((tip) => tip.id), ['a1', 'a2'])
})

test('findEntryPath resolves normal and compressed ids', () => {
  assert.deepEqual(findEntryPath(branchedTree, 'a2'), ['u1', 'a2'])
  assert.deepEqual(findEntryPath(branchedTree, 'c1'), ['u1', 'c1'])
  assert.deepEqual(findEntryPath(branchedTree, 'missing'), [])
})

test('forkedSessionTitle appends locale-aware suffix', () => {
  assert.equal(forkedSessionTitle('Plan', 'en'), 'Plan (fork)')
  assert.equal(forkedSessionTitle('计划', 'zh'), '计划（分叉）')
  assert.equal(forkedSessionTitle('  ', 'en'), '')
})
