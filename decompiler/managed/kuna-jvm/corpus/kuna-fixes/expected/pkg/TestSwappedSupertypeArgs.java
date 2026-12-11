package pkg;

public class TestSwappedSupertypeArgs<K, V> {
   abstract static class Coll<E> {
      abstract TestSwappedSupertypeArgs.Coll<E> asList();

      abstract void forEach(TestSwappedSupertypeArgs.Sink<? super E> var1);
   }

   abstract class Inverse extends TestSwappedSupertypeArgs.PairColl<V, K> {
      @Override
      void forEach(TestSwappedSupertypeArgs.Sink<? super TestSwappedSupertypeArgs.Pair<V, K>> action) {
         this.asList().forEach(action);
      }
   }

   interface Pair<A, B> {
      A first();
   }

   abstract static class PairColl<K, V> extends TestSwappedSupertypeArgs.Coll<TestSwappedSupertypeArgs.Pair<K, V>> {
   }

   interface Sink<T> {
      void take(T var1);
   }
}
