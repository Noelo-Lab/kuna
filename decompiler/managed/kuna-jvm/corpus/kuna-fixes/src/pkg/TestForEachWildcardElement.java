package pkg;

public abstract class TestForEachWildcardElement<K, V extends Number> {
   interface Table<A, B> {
      boolean has(A key);

      void put(A key, B value);
   }

   abstract V get(K key);

   abstract Table<K, V> table();

   public Table<K, V> getAll(Iterable<? extends K> keys) {
      Table<K, V> result = this.table();
      for (K key : keys) {
         if (!result.has(key)) {
            result.put(key, this.get(key));
         }
      }
      return result;
   }

   public int sum(Iterable<? extends V> values, K key) {
      int total = 0;
      for (V value : values) {
         total += value.intValue();
         this.table().put(key, value);
      }
      return total;
   }
}
