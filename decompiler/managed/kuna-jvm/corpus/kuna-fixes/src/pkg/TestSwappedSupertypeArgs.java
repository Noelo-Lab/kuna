package pkg;

public class TestSwappedSupertypeArgs<K, V> {
   interface Sink<T> {
      void take(T value);
   }

   interface Pair<A, B> {
      A first();
   }

   abstract static class Coll<E> {
      abstract Coll<E> asList();

      abstract void forEach(Sink<? super E> sink);
   }

   abstract static class PairColl<K, V> extends Coll<Pair<K, V>> {
   }

   abstract class Inverse extends PairColl<V, K> {
      @Override
      void forEach(Sink<? super Pair<V, K>> action) {
         this.asList().forEach(action);
      }
   }
}
