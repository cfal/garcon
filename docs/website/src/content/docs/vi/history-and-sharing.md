---
title: "Lịch sử, xuất và chia sẻ"
description: "Tải lại lịch sử gốc, xóa các tin nhắn đang hiển thị, xuất bản ghi hội thoại riêng tư và quản lý bản chụp chia sẻ công khai có thể thu hồi trong Garcon."
---

Bản ghi hội thoại hiển thị trong Garcon, lịch sử gốc của tác nhân và bản chụp đã xuất/chia sẻ là những bản ghi khác nhau. Hãy xử lý từng loại theo quy tắc lưu giữ và tiết lộ của nó.

## Tải lại lịch sử gốc {#reload-native-history}

Tải lại thủ công nhập lịch sử gốc hiện có cho phiên hiện tại. Nó hữu ích khi có điều chưa chắc chắn hoặc sau khi kết nối lại, nhưng không tạo lại mọi dòng trình bày chỉ có trong Garcon hay ngữ cảnh fork kế thừa. Việc có sẵn lịch sử gốc tùy thuộc vào tích hợp và máy thực thi.

Đừng dùng Tải lại thay cho việc kiểm tra xem một thao tác thay đổi đã chạy hay chưa. Hãy kiểm tra hệ thống tệp, trạng thái Git hoặc dịch vụ bên ngoài cho phù hợp trước khi thử lại một yêu cầu bị mất.

## Xóa lịch sử đang hiển thị {#clear-displayed-history}

Chỉ trong cuộc trò chuyện Shell và Notes, thao tác `/clear` viết thường, đứng riêng, yêu cầu xác nhận và một cuộc trò chuyện đang rảnh không có đầu vào đang chờ. Nó xóa chế độ xem sổ bản ghi hiện tại. **Xóa các tin nhắn trước đó**, cũng chỉ dành cho Shell và Notes, giữ lại tin nhắn người dùng đã lưu được chọn và mọi thứ sau nó.

Các dòng đã xóa sẽ biến mất khỏi tìm kiếm, bản xuất và ngữ cảnh bàn giao dẫn xuất từ sổ bản ghi trong tương lai. Các chia sẻ, fork, bản xuất đã tải xuống và tác dụng phụ của lệnh hiện có vẫn còn. Xóa không phải là hoàn tác cho các lệnh đã chạy cũng không phải xóa an toàn.

Cuộc trò chuyện với tác nhân AI không hỗ trợ các thao tác xóa này. Hãy dùng Tải lại gốc để xem lịch sử hiện có, hoặc [fork hoặc bàn giao](/vi/executors/handoffs/) để tiếp tục trong cuộc trò chuyện khác khi được hỗ trợ.

## Xuất riêng tư {#export-privately}

Xuất Markdown để đọc hoặc XML để trao đổi ngữ cảnh có cấu trúc. Lệnh xuất CLI đọc sổ bản ghi được lưu giữ hiện tại và hỗ trợ loại trừ theo danh mục như nội dung công cụ:

```sh
garcon-cli --runtime controller export <chat-id>
garcon-cli --runtime controller export <chat-id> --help
```

Kiểm tra nội dung đã xuất trước khi đính kèm ở nơi khác. Đầu ra công cụ, prompt và ngữ cảnh tệp được chỉ định có thể chứa thông tin xác thực hoặc mã nguồn độc quyền. Bản xuất riêng tư tự nó không công bố URL chia sẻ.

## Chia sẻ bản chụp {#share-a-snapshot}

Chia sẻ tạo hoặc cập nhật một bản chụp được lưu bền, không phải chế độ xem cập nhật theo cuộc trò chuyện. Mở hộp thoại chia sẻ có thể tạo/cập nhật bản chụp đó. Hãy xem lại nội dung và đối tượng trước khi sao chép liên kết. Thu hồi chia sẻ khi không còn ý định cho truy cập.

Ai có URL công khai đều có thể đọc bản chụp được chia sẻ mà không cần quyền truy cập không gian làm việc đã xác thực của bạn. Việc cập nhật hoặc xóa bản ghi hội thoại cục bộ không thu hồi được các bản sao đã tải xuống hoặc đã chia sẻ ở nơi khác. Hãy cấu hình đúng URL công khai của bộ điều khiển khi đứng sau reverse proxy.

## Lưu trữ hoặc xóa {#archive-or-delete}

Lưu trữ giữ cuộc trò chuyện để có thể lấy lại sau. Xóa là thao tác riêng và gỡ dữ liệu không gian làm việc được lưu giữ của cuộc trò chuyện. Lịch sử ticket tồn tại độc lập; xóa cuộc trò chuyện nguồn làm mất khả năng mở cuộc trò chuyện đó từ một mục hoạt động của ticket, chứ không xóa chính ticket.
