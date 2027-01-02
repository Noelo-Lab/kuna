import json
from pathlib import Path
from subprocess import CompletedProcess
import unittest

from scripts.decbench.nso import BASE, decompilation, parse_output, service_scores, signature, summarize


class NsoScoring(unittest.TestCase):
    def test_swapped_handles_fail_even_with_the_right_trap(self):
        body = ('unsigned long r; // x0\nr = CallSupervisor(0x45); *server = (unsigned int)svc_result(r,1); '
                '*client = (unsigned int)svc_result(r,2); return r;')
        self.assertTrue(all(service_scores('event', 'svcCreateEvent', body).values()))
        swapped = body.replace('server', 'tmp').replace('client', 'server').replace('tmp', 'client')
        self.assertFalse(service_scores('event', 'svcCreateEvent', swapped)['outputs'])
        self.assertFalse(service_scores('event', 'svcCreateEvent', body.replace('return r', 'return 0'))['outputs'])

    def test_event_stores_must_follow_the_trap_in_order_before_return(self):
        call = 'r = CallSupervisor(0x45);'
        server = '*server = svc_result(r,1);'
        client = '*client = svc_result(r,2);'
        ret = 'return r;'
        for body in (call + client + server + ret, server + call + client + ret,
                     call + server + ret + client, call + server + client + '*server = 0;' + ret):
            with self.subTest(body=body):
                self.assertFalse(service_scores('event', 'svcCreateEvent', body)['outputs'])

    def test_saved_pointer_is_not_a_kernel_argument(self):
        body = 'r = CallSupervisor(6,info,page,addr); *page = svc_result(r,1); return r;'
        scores = service_scores('query', 'svcQueryMemory', body)
        self.assertFalse(scores['arguments'])
        self.assertTrue(scores['outputs'])

    def test_signature_scores_signedness_and_arity_independently(self):
        expected = {'return': 'unsigned int', 'parameters': ['unsigned int', 'int']}
        self.assertEqual(signature('unsigned f(int a, unsigned b)', 'f', expected),
                         {'return': True, 'parameters': False})
        self.assertEqual(signature('int f(unsigned x, int y)', 'f', expected),
                         {'return': False, 'parameters': True})
        self.assertFalse(signature('unsigned f(unsigned a)', 'f', expected)['parameters'])

    def test_missing_bodies_stay_unscored_in_partial_and_failed_batches(self):
        failed = {'address': 4096, 'name': 'f', 'code': None, 'error': 'timeout'}
        good = {'address': 4100, 'name': 'g', 'code': 'int g(void) { return 0; }'}
        for status, batch in [(0, [failed, good]), (1, [failed])]:
            proc = CompletedProcess([], status, json.dumps({'functions': batch}), 'timeout')
            rows = parse_output('decompile-all', 'image', proc)['functions']
            self.assertEqual(rows[0]['error'], 'timeout')
            functions = {r['name']: dict(signature(r['code'], r['name'], {'return': 'int', 'parameters': []}),
                                         ged=None, type_match=None) for r in rows}
            self.assertIsNone(functions['f']['return'])
            self.assertIsNone(functions['f']['parameters'])
            totals = summarize([dict(entries=dict(entries=2, gt=2, exact=2, midbody=0, unknown=0),
                                     functions=functions)])
            self.assertEqual(totals['functions'], len(batch))
            self.assertEqual(totals['parameters_scored'], len(batch) - 1)
            self.assertEqual(totals['return_scored'], len(batch) - 1)

    def test_invocation_failure_without_function_errors_is_fatal(self):
        for stdout in ('', '{"functions":[]}', '{"functions":[{"address":4096,"code":"int f();"}]}'):
            with self.assertRaisesRegex(RuntimeError, 'bad invocation'):
                parse_output('decompile-all', 'image', CompletedProcess([], 1, stdout, 'bad invocation'))

    def test_register_local_matches_only_by_rebased_instruction(self):
        try:
            from decbench.metrics.type_match import TypeMatchMetric
        except ModuleNotFoundError as exc:
            if exc.name not in ('decbench', 'decbench.metrics'):
                raise
            self.skipTest('requires the DecBench scoring environment')
        row = {'name': 'sub', 'address': BASE + 4096, 'size': 12,
               'code': 'int sub(void) {\n  int v = read();\n  return v;\n}',
               'variables': [{'kind': 'register', 'name': 'v', 'type': 'int',
                              'addresses': [BASE + 4100], 'line_numbers': [2]}],
               'line_mappings': [{'line_number': 2, 'addresses': [BASE + 4100]}]}
        fn = decompilation(Path('.'), {4096: 'f'}, {4096: row}).functions['f']
        self.assertEqual(fn.line_mappings[0].addresses, [4100])
        self.assertEqual(fn.variables[0].line_numbers, [2])
        self.assertEqual(fn.variables[0].addresses, [4100])
        for address, expected in [(4100, 1.0), (4104, 0.0)]:
            truth = [{'type': ['int'], 'addresses': [address]}]
            score = TypeMatchMetric().compute_for_function(fn, ground_truth_vars=truth, backend='kuna')
            self.assertEqual(score.value, expected)

    def test_missing_ged_does_not_become_a_perfect_score(self):
        rows = [{'entries': dict(entries=n, gt=3, exact=n, unknown=0, midbody=0),
                 'functions': {'f': {'ged': ged, 'type_match': 0.5, 'parameters': False, 'return': True}}}
                for n, ged in [(1, None), (3, 0)]]
        result = summarize(rows)
        self.assertEqual(result['recall'], 4 / 6)
        self.assertEqual((result['functions'], result['ged_scored'], result['ged_perfect']), (2, 1, 1))
