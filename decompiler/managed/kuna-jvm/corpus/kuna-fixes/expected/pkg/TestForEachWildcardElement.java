package pkg;

public abstract class TestForEachWildcardElement<K, V extends Number> {
   abstract V get(K var1);

   abstract TestForEachWildcardElement.Table<K, V> table();

   public TestForEachWildcardElement.Table<K, V> getAll(Iterable<? extends K> var1) {
      TestForEachWildcardElement.Table var2 = this.table();

      for (K var4 : var1) {
         if (!var2.has(var4)) {
            var2.put(var4, this.get(var4));
         }
      }

      return var2;
   }

   public int sum(Iterable<? extends V> var1, K var2) {
      int var3 = 0;

      for (V var5 : var1) {
         var3 += var5.intValue();
         this.table().put(var2, var5);
      }

      return var3;
   }

   interface Table<A, B> {
      boolean has(A var1);

      void put(A var1, B var2);
   }
}
